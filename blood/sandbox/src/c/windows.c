// Runs a command in Windows' own sandbox, the "process security environment" of Windows 11 (processmodel.dll).
// Microsoft's Rust crate `mxc-sdk` calls the same functions. `sandbox_core` writes what the command may do.
#include <stdint.h>
#include <windows.h>

typedef HRESULT(WINAPI *CreateFn)(const void *spec, DWORD size, UINT32 flags, HANDLE *out);
typedef HRESULT(WINAPI *SupportFn)(UINT64 *flags);
typedef HRESULT(WINAPI *VersionFn)(DWORD major, BOOLEAN *available, DWORD *minor);
typedef void(WINAPI *CloseFn)(HANDLE env);

// From Microsoft's headers, which older SDKs lack.
enum { SECURITY_ENVIRONMENT = 35 | 0x00020000, CAN_HIDE = 1, MOST_WAIT_MS = 5000 };

typedef struct {
    CreateFn create;
    CloseFn close;
} Api;

typedef struct {
    HANDLE env, job, process, out, err;
    CloseFn close;
} Run;

static FARPROC find(HMODULE dll, const char *name) { return GetProcAddress(dll, name); }

// Whether this Windows has a sandbox that can also hide paths. Without that, logins would be open.
static BOOL load(Api *api) {
    HMODULE dll = LoadLibraryExW(L"processmodel.dll", NULL, LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!dll) return FALSE;
    api->create = (CreateFn)(void *)find(dll, "CreateProcessSecurityEnvironment");
    api->close = (CloseFn)(void *)find(dll, "CloseProcessSecurityEnvironment");
    SupportFn support = (SupportFn)(void *)find(dll, "QueryProcessSecurityEnvironmentSupport");
    VersionFn version = (VersionFn)(void *)find(dll, "IsProcessSecurityEnvironmentVersionSupported");
    if (!api->create || !api->close || !support) return FALSE;
    UINT64 flags = 0;
    if (FAILED(support(&flags)) || !(flags & CAN_HIDE)) return FALSE;
    BOOLEAN available = FALSE;
    DWORD minor = 0;
    return !version || (SUCCEEDED(version(1, &available, &minor)) && available);
}

int64_t cowork_sandbox_supported(void) {
    Api api;
    return load(&api);
}

// The text ends with a zero of ours. The caller frees it.
static wchar_t *wide(const uint8_t *text, size_t len) {
    if (len > INT_MAX / 4) return NULL;
    wchar_t *out = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, (len + 2) * sizeof(wchar_t));
    if (!out || len == 0) return out;
    if (MultiByteToWideChar(CP_UTF8, MB_ERR_INVALID_CHARS, (const char *)text, (int)len, out, (int)len)) return out;
    HeapFree(GetProcessHeap(), 0, out);
    return NULL;
}

static void drop(void *memory) {
    if (memory) HeapFree(GetProcessHeap(), 0, memory);
}

static void shut(HANDLE h) {
    if (h && h != INVALID_HANDLE_VALUE) CloseHandle(h);
}

// Only `theirs` goes to the command.
static BOOL make_pipe(HANDLE *read, HANDLE *write, BOOL they_write) {
    SECURITY_ATTRIBUTES inherit = {sizeof inherit, NULL, TRUE};
    if (!CreatePipe(read, write, &inherit, 0)) return FALSE;
    return SetHandleInformation(they_write ? *read : *write, HANDLE_FLAG_INHERIT, 0);
}

// Starts it and gives back a handle for the functions below, or 0 with what Windows said in `why`: first what failed
// (1 the sandbox, 2 the program, 3 anything else), then the code.
int64_t cowork_sandbox_start(const uint8_t *spec, size_t spec_len, const uint8_t *line, size_t line_len, const uint8_t *cwd, size_t cwd_len,
                             const uint8_t *env, size_t env_len, int64_t *why, size_t why_len) {
    int64_t part = 3, code = 0, result = 0;
    Api api;
    Run run = {0};
    HANDLE in = NULL, in_write = NULL, out_write = NULL, err_write = NULL;
    PROCESS_INFORMATION started = {0};
    STARTUPINFOEXW startup = {0};
    BOOL has_list = FALSE;
    wchar_t *w_line = wide(line, line_len), *w_cwd = wide(cwd, cwd_len), *w_env = wide(env, env_len);
    if (!w_line || !w_cwd || !w_env) { code = ERROR_NO_UNICODE_TRANSLATION; goto done; }
    if (!load(&api)) { part = 1; code = ERROR_CALL_NOT_IMPLEMENTED; goto done; }
    run.close = api.close;
    HRESULT made = api.create(spec, (DWORD)spec_len, 0, &run.env);
    if (FAILED(made) || !run.env) { part = 1; code = (int64_t)(uint32_t)made; goto done; }
    if (!make_pipe(&in, &in_write, FALSE) || !make_pipe(&run.out, &out_write, TRUE) || !make_pipe(&run.err, &err_write, TRUE)) goto failed;

    // If we end, so does all that the command started.
    run.job = CreateJobObjectW(NULL, NULL);
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION limits = {0};
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    if (!run.job || !SetInformationJobObject(run.job, JobObjectExtendedLimitInformation, &limits, sizeof limits)) goto failed;

    SIZE_T size = 0;
    InitializeProcThreadAttributeList(NULL, 2, 0, &size);
    startup.lpAttributeList = HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, size);
    if (!startup.lpAttributeList) goto failed;
    has_list = InitializeProcThreadAttributeList(startup.lpAttributeList, 2, 0, &size);
    HANDLE theirs[3] = {in, out_write, err_write};
    if (!has_list || !UpdateProcThreadAttribute(startup.lpAttributeList, 0, SECURITY_ENVIRONMENT, &run.env, sizeof run.env, NULL, NULL) ||
        !UpdateProcThreadAttribute(startup.lpAttributeList, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST, theirs, sizeof theirs, NULL, NULL))
        goto failed;
    startup.StartupInfo.cb = sizeof startup;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
    startup.StartupInfo.hStdInput = in;
    startup.StartupInfo.hStdOutput = out_write;
    startup.StartupInfo.hStdError = err_write;
    DWORD flags = CREATE_SUSPENDED | CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | EXTENDED_STARTUPINFO_PRESENT;
    if (!CreateProcessW(NULL, w_line, NULL, NULL, TRUE, flags, w_env, w_cwd, &startup.StartupInfo, &started)) {
        part = 2;
        code = GetLastError();
        goto done;
    }
    run.process = started.hProcess;
    // It hasn't run yet, so nothing that it starts can be outside the job.
    Run *kept = AssignProcessToJobObject(run.job, started.hProcess) ? HeapAlloc(GetProcessHeap(), 0, sizeof *kept) : NULL;
    if (!kept || ResumeThread(started.hThread) == (DWORD)-1) {
        code = GetLastError();
        TerminateProcess(started.hProcess, 1);
        WaitForSingleObject(started.hProcess, MOST_WAIT_MS);
        drop(kept);
        goto done;
    }
    *kept = run;
    result = (int64_t)(intptr_t)kept;
    goto done;
failed:
    code = GetLastError();
done:
    if (has_list) DeleteProcThreadAttributeList(startup.lpAttributeList);
    drop(startup.lpAttributeList);
    shut(started.hThread);
    shut(in);
    shut(in_write);
    shut(out_write);
    shut(err_write);
    drop(w_line);
    drop(w_cwd);
    drop(w_env);
    if (!result) {
        shut(run.process);
        shut(run.job);
        shut(run.out);
        shut(run.err);
        if (run.env) run.close(run.env);
        if (why_len >= 2) {
            why[0] = part;
            why[1] = code;
        }
    }
    return result;
}

// How many bytes of what it printed came, 0 if there are none now, and -1 if none can come anymore.
int64_t cowork_sandbox_read(int64_t handle, int64_t is_error, uint8_t *to, size_t len) {
    Run *run = (Run *)(intptr_t)handle;
    HANDLE from = is_error ? run->err : run->out;
    DWORD there = 0, got = 0;
    if (!PeekNamedPipe(from, NULL, 0, NULL, &there, NULL)) return -1;
    if (there == 0) return 0;
    if (there > len) there = (DWORD)len;
    return ReadFile(from, to, there, &got, NULL) ? (int64_t)got : -1;
}

// Waits this long at most. Its exit code goes to `code`.
int64_t cowork_sandbox_ended(int64_t handle, int64_t ms, int64_t *code, size_t code_len) {
    Run *run = (Run *)(intptr_t)handle;
    if (WaitForSingleObject(run->process, (DWORD)ms) != WAIT_OBJECT_0) return 0;
    DWORD exit = 1;
    GetExitCodeProcess(run->process, &exit);
    if (code_len) code[0] = (int32_t)exit;
    return 1;
}

// Ends all that still runs, and only then gives up the sandbox.
void cowork_sandbox_finish(int64_t handle) {
    Run *run = (Run *)(intptr_t)handle;
    TerminateJobObject(run->job, 1);
    WaitForSingleObject(run->process, MOST_WAIT_MS);
    for (int waited = 0; waited < MOST_WAIT_MS; waited += 5) {
        JOBOBJECT_BASIC_ACCOUNTING_INFORMATION now = {0};
        if (!QueryInformationJobObject(run->job, JobObjectBasicAccountingInformation, &now, sizeof now, NULL) || now.ActiveProcesses == 0) break;
        Sleep(5);
    }
    shut(run->process);
    shut(run->job);
    shut(run->out);
    shut(run->err);
    run->close(run->env);
    drop(run);
}

// Keeps a file, folder or link where it is. While we have it open like this, nobody can delete or move it, or a folder
// that it's in. What's in it can still change. 0 if it isn't there.
int64_t cowork_sandbox_pin(const uint8_t *path, size_t len) {
    wchar_t *name = wide(path, len);
    if (!name) return 0;
    DWORD kind = GetFileAttributesW(name);
    // Who may write to a link could let it lead somewhere else.
    BOOL is_link = kind != INVALID_FILE_ATTRIBUTES && (kind & FILE_ATTRIBUTE_REPARSE_POINT);
    HANDLE h = CreateFileW(name, FILE_READ_DATA, FILE_SHARE_READ | (is_link ? 0 : FILE_SHARE_WRITE), NULL, OPEN_EXISTING,
                           FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT, NULL);
    drop(name);
    return h == INVALID_HANDLE_VALUE ? 0 : (int64_t)(intptr_t)h;
}

void cowork_sandbox_unpin(int64_t handle) { shut((HANDLE)(intptr_t)handle); }

// The user's folder for temporary files, in UTF-8. Returns its length.
int64_t cowork_sandbox_temp(uint8_t *to, size_t len) {
    wchar_t path[MAX_PATH + 2];
    DWORD n = GetTempPathW(MAX_PATH + 1, path);
    if (n == 0 || n > MAX_PATH) return 0;
    return WideCharToMultiByte(CP_UTF8, 0, path, (int)n, (char *)to, (int)len, NULL, NULL);
}

// Usually C:\\Windows\\System32.
int64_t cowork_sandbox_system(uint8_t *to, size_t len) {
    wchar_t path[MAX_PATH + 1];
    UINT n = GetSystemDirectoryW(path, MAX_PATH);
    if (n == 0 || n >= MAX_PATH) return 0;
    return WideCharToMultiByte(CP_UTF8, 0, path, (int)n, (char *)to, (int)len, NULL, NULL);
}

// Not the ones in the network, which can take long to answer.
int64_t cowork_sandbox_disks(void) {
    DWORD all = GetLogicalDrives(), disks = 0;
    for (int i = 0; i < 26; i++) {
        wchar_t root[] = {(wchar_t)(L'A' + i), L':', L'\\', 0};
        if (!(all & (1u << i))) continue;
        UINT kind = GetDriveTypeW(root);
        if (kind == DRIVE_FIXED || kind == DRIVE_RAMDISK) disks |= 1u << i;
    }
    return disks;
}

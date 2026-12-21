use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use cowork_config::ProviderAuthMethod;
use serde_json::{Map, Value, json};

use super::{ActiveReplSession, PromptInputSource, PromptReply, sanitize};

#[cfg(unix)]
fn read_password_from_stdin() -> io::Result<String> {
    use std::io::Read;
    use std::os::unix::io::AsRawFd;

    struct EchoGuard {
        fd: libc::c_int,
        orig: libc::termios,
    }

    impl Drop for EchoGuard {
        fn drop(&mut self) {
            // SAFETY: `self.fd` is stdin and `self.orig` was initialized by `tcgetattr`.
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
            }
        }
    }

    let stdin = io::stdin();
    let fd = stdin.as_raw_fd();
    let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `fd` is a valid terminal descriptor and `orig` points to writable `termios`.
    if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` returned 0, so `orig` is initialized.
    let orig = unsafe { orig.assume_init() };
    let mut hidden = orig;
    hidden.c_lflag &= !libc::ECHO;
    hidden.c_lflag |= libc::ECHONL;
    // SAFETY: `fd` is valid and `hidden` is a modified copy of `orig`.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = EchoGuard { fd, orig };

    // Use `Read::read` rather than `BufRead::read_line` so `EINTR` surfaces as `Interrupted`.
    let mut lock = stdin.lock();
    let mut bytes = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match lock.read(&mut byte) {
            Ok(0) if bytes.is_empty() => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected end of file",
                ));
            }
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => bytes.push(byte[0]),
            Err(err) => return Err(err),
        }
    }
    while matches!(bytes.last(), Some(b'\r' | b'\n')) {
        bytes.pop();
    }
    String::from_utf8(bytes).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(windows)]
fn read_password_from_stdin() -> io::Result<String> {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE,
        SetConsoleMode,
    };

    struct ConsoleModeGuard {
        handle: HANDLE,
        orig: CONSOLE_MODE,
    }

    impl Drop for ConsoleModeGuard {
        fn drop(&mut self) {
            // SAFETY: `self.handle` is the verified standard input console handle acquired below.
            unsafe {
                SetConsoleMode(self.handle, self.orig);
            }
        }
    }

    // SAFETY: `GetStdHandle` is safe to call with `STD_INPUT_HANDLE`.
    let handle = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if handle == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    if handle.is_null() {
        return Err(io::Error::other("standard input handle unavailable"));
    }
    let mut orig: CONSOLE_MODE = 0;
    // SAFETY: `handle` is valid and `orig` is writable.
    if unsafe { GetConsoleMode(handle, &mut orig) } == 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: clears only `ENABLE_ECHO_INPUT` on the verified console input handle.
    if unsafe { SetConsoleMode(handle, orig & !ENABLE_ECHO_INPUT) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let _guard = ConsoleModeGuard { handle, orig };

    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "unexpected end of file",
        ));
    }
    let trimmed_len = line.trim_end_matches(['\r', '\n']).len();
    line.truncate(trimmed_len);
    Ok(line)
}

#[cfg(not(any(unix, windows)))]
fn read_password_from_stdin() -> io::Result<String> {
    let mut line = String::new();
    if io::stdin().read_line(&mut line)? == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "unexpected end of file",
        ));
    }
    let trimmed_len = line.trim_end_matches(['\r', '\n']).len();
    line.truncate(trimmed_len);
    Ok(line)
}

async fn read_auth_input(
    source: &mut PromptInputSource,
    prompt: &str,
    secret: bool,
    out: &mut dyn Write,
) -> anyhow::Result<Option<String>> {
    let reply = if !secret {
        source.read_turn_prompt(prompt, out).await?
    } else {
        write!(out, "{prompt}")?;
        out.flush()?;
        match source {
            PromptInputSource::Scripted(lines) => match lines.pop_front() {
                Some(line) if line == "__INTERRUPT__" => PromptReply::Interrupted,
                Some(line) => PromptReply::Line(line),
                None => PromptReply::Eof,
            },
            PromptInputSource::Interactive(_) => {
                let input = tokio::task::spawn_blocking(|| {
                    if io::stdin().is_terminal() {
                        // Keep the REPL alive on Ctrl-C so the password reader can restore
                        // terminal echo and return Interrupted.
                        #[cfg(unix)]
                        let _interrupt = tokio::signal::unix::signal(
                            tokio::signal::unix::SignalKind::interrupt(),
                        )?;
                        #[cfg(windows)]
                        let _interrupt = tokio::signal::windows::ctrl_c()?;
                        read_password_from_stdin().map(PromptReply::Line)
                    } else {
                        let mut line = String::new();
                        match io::stdin().read_line(&mut line)? {
                            0 => Ok(PromptReply::Eof),
                            _ => Ok(PromptReply::Line(line)),
                        }
                    }
                })
                .await?;
                match input {
                    Ok(reply) => reply,
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Interrupted | io::ErrorKind::UnexpectedEof
                        ) =>
                    {
                        PromptReply::Interrupted
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
    };
    match reply {
        PromptReply::Line(line) => Ok(Some(line.trim().to_owned())),
        PromptReply::Interrupted | PromptReply::Eof => {
            writeln!(out, "Connect cancelled.")?;
            Ok(None)
        }
    }
}

async fn choose_method<'a>(
    methods: &'a [ProviderAuthMethod],
    provider: &str,
    source: &mut PromptInputSource,
    out: &mut dyn Write,
) -> anyhow::Result<Option<&'a ProviderAuthMethod>> {
    if methods.len() <= 1 {
        return Ok(methods.first());
    }
    writeln!(out, "Auth methods for {}:", sanitize(provider))?;
    for (i, method) in methods.iter().enumerate() {
        writeln!(
            out,
            "  {}. {} [{}]",
            i + 1,
            sanitize(&method.label),
            sanitize(&method.id)
        )?;
    }
    loop {
        let Some(choice) =
            read_auth_input(source, "Select a method or cancel: ", false, out).await?
        else {
            return Ok(None);
        };
        if matches!(
            choice.to_ascii_lowercase().as_str(),
            "cancel" | "c" | "q" | "quit"
        ) {
            writeln!(out, "Connect cancelled.")?;
            return Ok(None);
        }
        if choice.is_empty() {
            return Ok(methods.first());
        }
        let index = choice.parse::<usize>().ok().and_then(|n| n.checked_sub(1));
        if let Some(method) = index.and_then(|i| methods.get(i)).or_else(|| {
            methods
                .iter()
                .find(|method| method.id.eq_ignore_ascii_case(&choice))
        }) {
            return Ok(Some(method));
        }
        writeln!(out, "Invalid selection. Enter a number or method ID.")?;
    }
}

impl ActiveReplSession {
    pub(super) async fn connect_provider(
        &mut self,
        provider: &str,
        source: &mut PromptInputSource,
        out: &mut dyn Write,
    ) -> anyhow::Result<()> {
        let cwd = self.cwd.to_string_lossy();
        let response = self
            .rpc
            .request(
                "cowork/provider/authMethods/read",
                Some(json!({ "cwd": cwd })),
            )
            .await?;
        let Some(methods) = response["event"]["methods"].get(provider) else {
            writeln!(out, "Error: Unknown provider {}.", sanitize(provider))?;
            return Ok(());
        };
        let methods: Vec<ProviderAuthMethod> = serde_json::from_value(methods.clone())?;
        let Some(method) = choose_method(&methods, provider, source, out).await? else {
            return Ok(());
        };
        let mut params = json!({ "cwd": cwd, "provider": provider, "methodId": method.id });
        let result = if method.method_type == "oauth" {
            let response = self
                .rpc
                .request("cowork/provider/auth/authorize", Some(params.clone()))
                .await?;
            let challenge = &response["event"]["challenge"];
            for key in ["instructions", "url", "command"] {
                if let Some(text) = challenge[key].as_str() {
                    writeln!(out, "{}", sanitize(text))?;
                }
            }
            out.flush()?;
            if method.oauth_mode.as_deref() != Some("auto") {
                return Ok(());
            }
            // Codex allows five minutes for the user to finish browser sign-in.
            self.rpc
                .request_with_timeout(
                    "cowork/provider/auth/callback",
                    Some(params),
                    Duration::from_secs(330),
                )
                .await?
        } else if let Some(fields) = method.fields.as_deref().filter(|f| !f.is_empty()) {
            let mut values = Map::new();
            for field in fields {
                let required = field.required == Some(true);
                let suffix = if required { " (required)" } else { "" };
                let label = sanitize(&field.label);
                let prompt = format!("{provider} {label}{suffix}: ");
                let secret = field.kind == "password" || field.secret == Some(true);
                let Some(value) = read_auth_input(source, &prompt, secret, out).await? else {
                    return Ok(());
                };
                if !value.is_empty() {
                    values.insert(field.id.clone(), Value::String(value));
                } else if required {
                    writeln!(out, "{label} is required.")?;
                    return Ok(());
                }
            }
            params["values"] = Value::Object(values);
            self.rpc
                .request("cowork/provider/auth/setConfig", Some(params))
                .await?
        } else {
            let Some(key) =
                read_auth_input(source, &format!("{provider} API key: "), true, out).await?
            else {
                return Ok(());
            };
            if key.is_empty() {
                writeln!(out, "API key is required for {provider}.")?;
                return Ok(());
            }
            params["apiKey"] = Value::String(key);
            self.rpc
                .request("cowork/provider/auth/setApiKey", Some(params))
                .await?
        };
        if let Some(message) = result["event"]["message"].as_str() {
            writeln!(out, "{}", sanitize(message))?;
        }
        Ok(())
    }
}

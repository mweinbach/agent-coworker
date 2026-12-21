use std::io::{self, IsTerminal, Write};
use std::time::Duration;

use cowork_config::ProviderAuthMethod;
use serde_json::{Map, Value, json};

use super::{ActiveReplSession, PromptInputSource, PromptReply, sanitize};

/// Where hidden input is inside a terminal escape sequence.
#[cfg_attr(not(any(unix, windows)), allow(dead_code))]
enum EscapeState {
    Ground,
    /// After `ESC`.
    Escape,
    /// After `ESC [`.
    CsiStart,
    /// Inside `ESC [ …` or `ESC O …`, until its final byte.
    Sequence,
}

/// Reads one hidden line from a terminal that no longer edits lines or handles Ctrl-C itself.
///
/// `next_byte` yields UTF-8 input, or `None` once the terminal is gone. Ctrl-C returns
/// `Interrupted`; Ctrl-D on an empty line and a closed terminal return `UnexpectedEof`. Escape
/// sequences (arrow keys, bracketed paste markers) are dropped whole.
#[cfg_attr(not(any(unix, windows)), allow(dead_code))]
fn read_secret_line(mut next_byte: impl FnMut() -> io::Result<Option<u8>>) -> io::Result<String> {
    let mut secret = Vec::new();
    let mut escape = EscapeState::Ground;
    loop {
        let Some(byte) = next_byte()? else {
            return Err(io::ErrorKind::UnexpectedEof.into());
        };
        // A byte that cannot continue the sequence ends it and is handled as ordinary input, so
        // Ctrl-C and Enter always work and a lone Esc does not eat the next character.
        escape = match (escape, byte) {
            (_, 0x1b) => EscapeState::Escape,
            (EscapeState::Escape, b'[') => EscapeState::CsiStart,
            (EscapeState::Escape, b'O') => EscapeState::Sequence,
            // The Linux console sends F1-F5 as `ESC [ [ A` to `ESC [ [ E`.
            (EscapeState::CsiStart, b'[') => EscapeState::Sequence,
            (EscapeState::CsiStart | EscapeState::Sequence, 0x20..=0x3f) => EscapeState::Sequence,
            (EscapeState::CsiStart | EscapeState::Sequence, 0x40..=0x7e) => {
                escape = EscapeState::Ground;
                continue;
            }
            _ => EscapeState::Ground,
        };
        if !matches!(escape, EscapeState::Ground) {
            continue;
        }
        match byte {
            b'\n' | b'\r' => break,
            // Ctrl-C
            0x03 => return Err(io::ErrorKind::Interrupted.into()),
            // Ctrl-D
            0x04 if secret.is_empty() => return Err(io::ErrorKind::UnexpectedEof.into()),
            // Backspace: drop one whole UTF-8 character.
            0x08 | 0x7f => while secret.pop().is_some_and(|b: u8| b & 0xc0 == 0x80) {},
            // Ctrl-U
            0x15 => secret.clear(),
            0x00..=0x1f => {}
            _ => secret.push(byte),
        }
    }
    String::from_utf8(secret).map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))
}

#[cfg(unix)]
fn read_password_from_stdin() -> io::Result<String> {
    read_password_from_terminal(libc::STDIN_FILENO)
}

#[cfg(unix)]
fn read_password_from_terminal(fd: libc::c_int) -> io::Result<String> {
    struct TerminalGuard {
        fd: libc::c_int,
        orig: libc::termios,
    }

    impl Drop for TerminalGuard {
        fn drop(&mut self) {
            // SAFETY: `self.fd` is the terminal `self.orig` was read from by `tcgetattr`.
            unsafe {
                libc::tcsetattr(self.fd, libc::TCSANOW, &self.orig);
            }
        }
    }

    let mut orig = std::mem::MaybeUninit::<libc::termios>::uninit();
    // SAFETY: `orig` points to writable `termios`; a bad `fd` is reported as an error.
    if unsafe { libc::tcgetattr(fd, orig.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: `tcgetattr` returned 0, so `orig` is initialized.
    let orig = unsafe { orig.assume_init() };
    let mut hidden = orig;
    // Canonical mode caps a line at MAX_CANON (1024 bytes on macOS) and stalls on longer secrets.
    // Tokio's SIGINT handler never interrupts `read`, so Ctrl-C has to arrive as a byte.
    hidden.c_lflag &= !(libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG);
    hidden.c_cc[libc::VMIN] = 1;
    hidden.c_cc[libc::VTIME] = 0;
    let guard = TerminalGuard { fd, orig };
    // SAFETY: `fd` is a terminal and `hidden` is a modified copy of its settings.
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err(io::Error::last_os_error());
    }

    // Read the descriptor directly: `io::stdin()` would buffer input typed after the newline,
    // where the line editor cannot see it.
    let secret = read_secret_line(|| {
        let mut byte = 0_u8;
        loop {
            // SAFETY: `byte` is one writable byte.
            match unsafe { libc::read(fd, (&raw mut byte).cast(), 1) } {
                1 => return Ok(Some(byte)),
                0 => return Ok(None),
                _ => {
                    let err = io::Error::last_os_error();
                    // An unrelated signal, such as a window resize, must not cancel the prompt.
                    if err.kind() != io::ErrorKind::Interrupted {
                        return Err(err);
                    }
                }
            }
        }
    });
    drop(guard);
    let _ = writeln!(io::stdout());
    secret
}

#[cfg(windows)]
fn read_password_from_stdin() -> io::Result<String> {
    use windows_sys::Win32::Foundation::{HANDLE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Console::{
        CONSOLE_MODE, ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, GetConsoleMode,
        GetStdHandle, ReadConsoleW, STD_INPUT_HANDLE, SetConsoleMode,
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
    let guard = ConsoleModeGuard { handle, orig };
    let hidden = orig & !(ENABLE_ECHO_INPUT | ENABLE_LINE_INPUT | ENABLE_PROCESSED_INPUT);
    // SAFETY: `handle` is the verified console input handle.
    if unsafe { SetConsoleMode(handle, hidden) } == 0 {
        return Err(io::Error::last_os_error());
    }

    let mut utf8 = std::collections::VecDeque::new();
    let mut high_surrogate = None;
    let secret = read_secret_line(|| {
        loop {
            if let Some(byte) = utf8.pop_front() {
                return Ok(Some(byte));
            }
            let mut unit = 0_u16;
            let mut read = 0_u32;
            // SAFETY: `handle` is a console input handle; `unit` holds the one UTF-16 unit
            // requested, `read` is writable, and a null input control is allowed.
            let ok = unsafe {
                ReadConsoleW(
                    handle,
                    (&raw mut unit).cast(),
                    1,
                    &mut read,
                    std::ptr::null(),
                )
            };
            if ok == 0 {
                return Err(io::Error::last_os_error());
            }
            if read == 0 {
                return Ok(None);
            }
            if high_surrogate.is_none() && (0xd800..0xdc00).contains(&unit) {
                high_surrogate = Some(unit);
                continue;
            }
            for decoded in char::decode_utf16(high_surrogate.take().into_iter().chain([unit])) {
                let ch = decoded.map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
                utf8.extend(ch.encode_utf8(&mut [0; 4]).bytes());
            }
        }
    });
    drop(guard);
    let _ = writeln!(io::stdout());
    secret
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
                        // Ctrl-C is read as a byte. This keeps an interrupt sent any other way
                        // from ending the process with terminal echo still off.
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

#[cfg(test)]
mod tests {
    use super::*;

    fn type_keys(input: &[u8]) -> Result<String, io::ErrorKind> {
        let mut bytes = input.iter().copied();
        read_secret_line(|| Ok(bytes.next())).map_err(|err| err.kind())
    }

    #[test]
    fn secret_line_ends_cancels_and_edits() {
        assert_eq!(type_keys(b"key\nrest"), Ok("key".to_owned()));
        assert_eq!(type_keys(b"key\r"), Ok("key".to_owned()));
        assert_eq!(type_keys(b"\n"), Ok(String::new()));

        assert_eq!(type_keys(b"abc\x03\n"), Err(io::ErrorKind::Interrupted));
        assert_eq!(type_keys(b"\x04"), Err(io::ErrorKind::UnexpectedEof));
        assert_eq!(type_keys(b"abc\x04\n"), Ok("abc".to_owned()));
        assert_eq!(type_keys(b""), Err(io::ErrorKind::UnexpectedEof));
        assert_eq!(type_keys(b"cut off"), Err(io::ErrorKind::UnexpectedEof));

        assert_eq!(type_keys(b"\x7fab\x7f\x08c\n"), Ok("c".to_owned()));
        assert_eq!(
            type_keys("a\u{e9}\u{1f511}\x7f\x7fb\n".as_bytes()),
            Ok("ab".to_owned())
        );
        assert_eq!(type_keys(b"wrong\x15right\n"), Ok("right".to_owned()));
        assert_eq!(type_keys(b"a\x01\t\x1a\0b\n"), Ok("ab".to_owned()));
        assert_eq!(type_keys(b"\xff\n"), Err(io::ErrorKind::InvalidData));
    }

    #[test]
    fn secret_line_drops_whole_escape_sequences() {
        for sequence in [
            "\x1b[A",
            "\x1b[1;5C",
            "\x1b[3~",
            "\x1bOP",
            "\x1b[[A",
            "\x1b\x1b[D",
            "\x1b",
        ] {
            assert_eq!(
                type_keys(format!("ab{sequence}cd\n").as_bytes()),
                Ok("abcd".to_owned()),
                "{sequence:?}"
            );
        }
        assert_eq!(
            type_keys(b"\x1b[200~pasted-key\x1b[201~\n"),
            Ok("pasted-key".to_owned())
        );
        for unfinished in ["\x1b", "\x1b[", "\x1b[1;", "\x1bO"] {
            assert_eq!(
                type_keys(format!("ab{unfinished}\x03").as_bytes()),
                Err(io::ErrorKind::Interrupted),
                "{unfinished:?}"
            );
            assert_eq!(
                type_keys(format!("ab{unfinished}\n").as_bytes()),
                Ok("ab".to_owned()),
                "{unfinished:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn terminal_prompt_takes_ctrl_c_and_long_secrets_then_restores_settings() {
        use std::io::Read;
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};

        fn settings(fd: libc::c_int) -> libc::termios {
            let mut termios = std::mem::MaybeUninit::uninit();
            // SAFETY: `termios` is writable and only read once `tcgetattr` succeeded.
            unsafe {
                assert_eq!(libc::tcgetattr(fd, termios.as_mut_ptr()), 0);
                termios.assume_init()
            }
        }

        let long = "k".repeat(3000);
        for (typed, expected) in [
            ("abc\x03".to_owned(), Err(io::ErrorKind::Interrupted)),
            ("\x04".to_owned(), Err(io::ErrorKind::UnexpectedEof)),
            (format!("{long}\n"), Ok(long)),
        ] {
            let (mut master, mut slave) = (0, 0);
            // SAFETY: both descriptors are writable; the name, termios and size are optional.
            let opened = unsafe {
                libc::openpty(
                    &mut master,
                    &mut slave,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                )
            };
            assert_eq!(opened, 0, "{}", io::Error::last_os_error());
            // SAFETY: `openpty` returned two new descriptors that nothing else owns.
            let (mut master, slave) = unsafe {
                (
                    std::fs::File::from_raw_fd(master),
                    OwnedFd::from_raw_fd(slave),
                )
            };
            let fd = slave.as_raw_fd();
            let before = settings(fd);
            assert_ne!(before.c_lflag & libc::ECHO, 0);

            let (tx, rx) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let _ = tx.send(read_password_from_terminal(fd).map_err(|err| err.kind()));
            });
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while settings(fd).c_lflag & libc::ICANON != 0 {
                assert!(std::time::Instant::now() < deadline, "prompt never started");
                std::thread::sleep(Duration::from_millis(5));
            }
            assert_eq!(settings(fd).c_lflag & (libc::ECHO | libc::ISIG), 0);
            master.write_all(typed.as_bytes()).unwrap();
            assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(expected));

            let after = settings(fd);
            let flags = libc::ECHO | libc::ECHONL | libc::ICANON | libc::ISIG;
            assert_eq!(after.c_lflag & flags, before.c_lflag & flags);
            assert_eq!(after.c_cc, before.c_cc);
            drop(slave);
            let mut echoed = Vec::new();
            // Linux reports a closed terminal as an error rather than end of file.
            let _ = master.read_to_end(&mut echoed);
            assert_eq!(echoed, b"", "hidden input was echoed");
        }
    }
}

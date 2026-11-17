//! Shell integration for PowerShell (see `docs/daemon.md` and the terminal OSC parsers in
//! `lapce-app/src/terminal/raw.rs`).
//!
//! PowerShell does not report its working directory or prompt boundaries on its own, so
//! the app's cwd-based tab titles, prompt jumping and split-directory inheritance have
//! nothing to read. This wraps the existing `prompt` function so it additionally emits
//! OSC 133 `D`/`A`/`B` and OSC 7, leaving the prompt text itself untouched.
//!
//! The script is passed as `-EncodedCommand` (UTF-16LE base64), which avoids every
//! quoting problem when the command line is rebuilt for ConPTY. Set
//! `CUBICULUMCODE_SHELL_INTEGRATION=0` to turn it off.

const SCRIPT: &str = r#"
$global:__cubiculumcode_prompt = $function:prompt
function global:prompt {
    $e = [char]27
    $b = [char]7
    $p = $global:__cubiculumcode_prompt
    $text = if ($p) { & $p } else { "PS $($executionContext.SessionState.Path.CurrentLocation)> " }
    $cwd = ''
    try {
        $loc = $executionContext.SessionState.Path.CurrentLocation
        if ($loc.Provider.Name -eq 'FileSystem') {
            $cwd = $loc.ProviderPath -replace '\\', '/'
        }
    } catch {}
    $seq = "$e]133;D$b"
    if ($cwd) { $seq += "$e]7;file://localhost/$cwd$b" }
    $seq += "$e]133;A$b"
    "$seq$text$e]133;B$b"
}
try {
    # Report each accepted command line (OSC 633 E) and that it started (OSC 133 C). The
    # history hook runs when a line is accepted and does not replace Enter or line editing.
    $global:__cubiculumcode_history = (Get-PSReadLineOption).AddToHistoryHandler
    Set-PSReadLineOption -AddToHistoryHandler {
        param([string]$line)
        $clean = ($line -replace '[\x00-\x1f]', ' ').Trim()
        if ($clean) {
            $e = [char]27
            $b = [char]7
            [Console]::Write("$e]633;E;$clean$b$e]133;C$b")
        }
        if ($global:__cubiculumcode_history) { return (& $global:__cubiculumcode_history $line) }
        return $true
    }
} catch {}
"#;

pub fn enabled() -> bool {
    std::env::var("CUBICULUMCODE_SHELL_INTEGRATION").map_or(true, |value| value != "0")
}

/// True for a bare `powershell` / `pwsh` program name.
pub fn is_powershell(program: &str) -> bool {
    let name = program
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(program)
        .to_ascii_lowercase();
    matches!(
        name.as_str(),
        "powershell" | "powershell.exe" | "pwsh" | "pwsh.exe"
    )
}

/// Arguments that start PowerShell, keep it interactive and run the integration script.
pub fn powershell_args() -> Vec<String> {
    vec![
        "-NoLogo".to_string(),
        "-NoExit".to_string(),
        "-EncodedCommand".to_string(),
        encoded_script(),
    ]
}

fn encoded_script() -> String {
    let utf16: Vec<u8> = SCRIPT
        .trim()
        .encode_utf16()
        .flat_map(|unit| unit.to_le_bytes())
        .collect();
    base64(&utf16)
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = (u32::from(chunk[0]) << 16)
            | (u32::from(*chunk.get(1).unwrap_or(&0)) << 8)
            | u32::from(*chunk.get(2).unwrap_or(&0));
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn recognises_only_powershell_programs() {
        assert!(is_powershell("powershell.exe"));
        assert!(is_powershell(r"C:\Program Files\PowerShell\7\pwsh.exe"));
        assert!(is_powershell("pwsh"));
        assert!(!is_powershell("cmd.exe"));
        assert!(!is_powershell("bash"));
    }

    #[test]
    fn script_emits_prompt_marks_and_cwd_and_survives_encoding() {
        assert!(SCRIPT.contains("133;D") && SCRIPT.contains("133;A") && SCRIPT.contains("]7;file://"));
        assert!(SCRIPT.contains("633;E;") && SCRIPT.contains("133;C"));
        let args = powershell_args();
        assert_eq!(args[2], "-EncodedCommand");
        // A UTF-16 payload of this script is several hundred bytes of base64.
        assert!(args[3].len() > 400 && args[3].is_ascii());
    }
}

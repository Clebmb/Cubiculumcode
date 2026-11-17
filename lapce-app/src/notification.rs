//! Desktop notifications for work that finished outside the visible workspace.
//!
//! There is no notification crate in the tree, so each platform uses the helper it
//! already ships. Delivery is best-effort: a missing or blocked helper must never
//! disturb the terminal.

use std::process::{Command, Stdio};

/// Notify without blocking the UI thread. The helper is waited for on a short-lived
/// thread so it can exit without leaving a zombie behind.
pub fn notify(title: &str, body: &str) {
    let title = title.to_owned();
    let body = body.to_owned();
    std::thread::spawn(move || match spawn_notification(&title, &body) {
        Ok(mut child) => {
            let _ = child.wait();
        }
        Err(err) => {
            tracing::debug!("desktop notification unavailable: {err}");
        }
    });
}

pub fn waiting_body(workspace: &str) -> String {
    format!("{workspace} is waiting for input")
}

pub fn exit_body(workspace: &str, code: i32) -> String {
    format!("{workspace} exited with code {code}")
}

#[cfg(unix)]
fn spawn_notification(title: &str, body: &str) -> std::io::Result<std::process::Child> {
    #[cfg(target_os = "macos")]
    {
        Command::new("osascript")
            .args([
                "-e",
                "on run argv",
                "-e",
                "display notification (item 2 of argv) with title (item 1 of argv)",
                "-e",
                "end run",
                title,
                body,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }

    #[cfg(not(target_os = "macos"))]
    {
        Command::new("notify-send")
            .args([
                "-a",
                "dev.cubiculumcode.cubiculumcode",
                "-c",
                "terminal",
                title,
                body,
            ])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
    }
}

#[cfg(windows)]
fn spawn_notification(title: &str, body: &str) -> std::io::Result<std::process::Child> {
    use std::os::windows::process::CommandExt;

    use base64::{Engine as _, engine::general_purpose::STANDARD};

    // Encode both strings so a workspace name cannot terminate the PowerShell string
    // or the generated XML. The built-in Windows PowerShell AUMID lets an unpackaged
    // app raise a toast without registering a shortcut first.
    let title = STANDARD.encode(title);
    let body = STANDARD.encode(body);
    let script = format!(
        concat!(
            "[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] > $null; ",
            "$template = [Windows.UI.Notifications.ToastNotificationManager]::GetTemplateContent([Windows.UI.Notifications.ToastTemplateType]::ToastText02); ",
            "$nodes = $template.GetElementsByTagName('text'); ",
            "$nodes.Item(0).AppendChild($template.CreateTextNode([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{title}')))) > $null; ",
            "$nodes.Item(1).AppendChild($template.CreateTextNode([Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('{body}')))) > $null; ",
            "$toast = [Windows.UI.Notifications.ToastNotification]::new($template); ",
            "[Windows.UI.Notifications.ToastNotificationManager]::CreateToastNotifier('{{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}}\\WindowsPowerShell\\v1.0\\powershell.exe').Show($toast)"
        ),
        title = title,
        body = body
    );
    Command::new("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-WindowStyle",
            "Hidden",
            "-Command",
            &script,
        ])
        .creation_flags(0x0800_0000) // CREATE_NO_WINDOW: no console flash from a GUI app.
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notification_text_names_the_workspace_and_exit_code() {
        assert_eq!(waiting_body("review"), "review is waiting for input");
        assert_eq!(exit_body("review", 3), "review exited with code 3");
    }
}

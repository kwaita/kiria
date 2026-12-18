//! Opt-in Discord Rich Presence, sent through the local Discord IPC client.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{SystemTime, UNIX_EPOCH};

use discord_rich_presence::{
    activity::{Activity, Timestamps},
    DiscordIpc, DiscordIpcClient,
};

const APP_ID: &str = "1583495319209902193";

enum Message {
    Update { details: String, state: String },
    Stop,
}

pub struct Presence {
    tx: Sender<Message>,
    errors: Receiver<String>,
    last: Option<(String, String)>,
}

impl Presence {
    pub fn new() -> Self {
        let (tx, rx) = channel();
        let (error_tx, errors) = channel();
        let started_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(i64::MAX as u128) as i64;
        std::thread::spawn(move || {
            let mut client: Option<DiscordIpcClient> = None;
            while let Ok(message) = rx.recv() {
                match message {
                    Message::Update { details, state } => {
                        if client.is_none() {
                            let mut connection = DiscordIpcClient::new(APP_ID);
                            match connection.connect() {
                                Ok(()) => client = Some(connection),
                                Err(error) => {
                                    let _ = error_tx.send(format!("Discord RPC: {error}"));
                                    continue;
                                }
                            }
                        }
                        let activity = Activity::new()
                            .details(&details)
                            .state(&state)
                            .timestamps(Timestamps::new().start(started_at));
                        let failed = if let Some(connection) = &mut client {
                            if let Err(error) = connection.set_activity(activity) {
                                let _ = error_tx.send(format!("Discord RPC: {error}"));
                                let _ = connection.close();
                                true
                            } else {
                                false
                            }
                        } else {
                            false
                        };
                        if failed {
                            client = None;
                        }
                    }
                    Message::Stop => break,
                }
            }
            if let Some(mut connection) = client {
                let _ = connection.clear_activity();
                let _ = connection.close();
            }
        });
        Self {
            tx,
            errors,
            last: None,
        }
    }

    pub fn update(&mut self, workspace: &str, file: &str, language: &str) {
        let (details, state) = activity_text(workspace, file, language);
        if self
            .last
            .as_ref()
            .is_some_and(|(prev_details, prev_state)| {
                prev_details == &details && prev_state == &state
            })
        {
            return;
        }
        if self
            .tx
            .send(Message::Update {
                details: details.clone(),
                state: state.clone(),
            })
            .is_ok()
        {
            self.last = Some((details, state));
        }
    }

    pub fn poll_error(&self) -> Option<String> {
        self.errors.try_recv().ok()
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        let _ = self.tx.send(Message::Stop);
    }
}

fn activity_text(workspace: &str, file: &str, language: &str) -> (String, String) {
    let details = clip(
        if file.is_empty() {
            "Welcome Screen"
        } else {
            file
        },
        128,
    );
    let state = clip(&format!("{workspace} · {language}"), 128);
    (details, state)
}

fn clip(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn activity_includes_workspace_file_language_and_handles_missing_values() {
        assert_eq!(
            activity_text("kiria", "app.rs", "Rust"),
            ("app.rs".into(), "kiria · Rust".into())
        );
        assert_eq!(
            activity_text("No workspace", "", "Plain Text"),
            ("Welcome Screen".into(), "No workspace · Plain Text".into())
        );
        assert_eq!(
            activity_text("kiria", "Image: cover.png", "Image"),
            ("Image: cover.png".into(), "kiria · Image".into())
        );
    }

    #[test]
    fn activity_fields_are_limited_by_characters() {
        let (details, state) = activity_text(&"w".repeat(150), &"f".repeat(150), "Rust");
        assert_eq!(details.chars().count(), 128);
        assert_eq!(state.chars().count(), 128);
    }
}

//! Geteilte Zwischenablage (Text). Eigener Thread, weil die Zwischenablage
//! unter Linux nur so lange bereitsteht, wie das Objekt lebt.

use std::{sync::mpsc, time::Duration};

const MAX_LEN: usize = 1024 * 1024;

pub struct Clip {
    tx: mpsc::Sender<String>,
}

impl Clip {
    /// `on_change` wird bei jeder neuen lokalen Kopie aufgerufen
    pub fn start(on_change: impl Fn(String) + Send + 'static) -> Clip {
        let (tx, rx) = mpsc::channel::<String>();
        std::thread::Builder::new()
            .name("lifeline-clipboard".into())
            .spawn(move || {
                crate::desk::follow();
                let mut cb = None;
                let mut last: Option<String> = None;
                loop {
                    if cb.is_none() {
                        cb = arboard::Clipboard::new().ok();
                    }
                    match rx.recv_timeout(Duration::from_millis(700)) {
                        Ok(text) => {
                            crate::desk::follow();
                            if let Some(c) = cb.as_mut() {
                                if last.as_deref() != Some(text.as_str()) && c.set_text(text.clone()).is_ok() {
                                    last = Some(text);
                                }
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => {
                            crate::desk::follow();
                            let Some(c) = cb.as_mut() else { continue };
                            let Ok(t) = c.get_text() else { continue };
                            match &last {
                                // Erster Blick: vorhandenen Inhalt nicht ungefragt schicken
                                None => last = Some(t),
                                Some(l) if *l != t => {
                                    last = Some(t.clone());
                                    if !t.is_empty() && t.len() <= MAX_LEN {
                                        on_change(t);
                                    }
                                }
                                _ => {}
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .expect("Zwischenablage-Thread");
        Clip { tx }
    }

    pub fn set(&self, text: String) {
        if text.len() <= MAX_LEN {
            let _ = self.tx.send(text);
        }
    }
}

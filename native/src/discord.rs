use serde_json::{json, Value};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct DiscordIpc {
    client_id: String,
    pipe: Option<File>,
    nonce_counter: u64,
}

impl DiscordIpc {
    pub fn new(client_id: String) -> Self {
        Self {
            client_id,
            pipe: None,
            nonce_counter: 1,
        }
    }

    pub fn is_connected(&self) -> bool {
        self.pipe.is_some()
    }

    pub fn connect(&mut self) -> Result<String, String> {
        self.close();
        for i in 0..10 {
            let path = format!(r"\\.\pipe\discord-ipc-{i}");
            if !Path::new(&path).exists() {
                continue;
            }
            if let Ok(file) = OpenOptions::new().read(true).write(true).open(&path) {
                self.pipe = Some(file);
                let payload = json!({ "v": 1, "client_id": self.client_id });
                if self.send(0, &payload).is_ok() {
                    if let Ok((1, resp)) = self.recv() {
                        if resp.get("evt").and_then(|v| v.as_str()) == Some("READY") {
                            let user = resp
                                .pointer("/data/user/username")
                                .and_then(|v| v.as_str())
                                .unwrap_or("unknown")
                                .to_string();
                            return Ok(user);
                        }
                    }
                }
                self.close();
            }
        }
        Err("Discord IPC pipe not available".to_string())
    }

    fn send(&mut self, op: u32, payload: &Value) -> Result<(), String> {
        let pipe = self.pipe.as_mut().ok_or("Not connected")?;
        let data = serde_json::to_vec(payload).map_err(|e| e.to_string())?;
        let mut frame = Vec::with_capacity(8 + data.len());
        frame.extend_from_slice(&op.to_le_bytes());
        frame.extend_from_slice(&(data.len() as u32).to_le_bytes());
        frame.extend_from_slice(&data);
        pipe.write_all(&frame).map_err(|e| e.to_string())?;
        pipe.flush().map_err(|e| e.to_string())
    }

    fn recv(&mut self) -> Result<(u32, Value), String> {
        let pipe = self.pipe.as_mut().ok_or("Not connected")?;
        let mut header = [0u8; 8];
        pipe.read_exact(&mut header).map_err(|e| e.to_string())?;
        let op = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
        let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        if len > 1024 * 1024 {
            return Err("Frame too large".to_string());
        }
        let mut buf = vec![0u8; len];
        pipe.read_exact(&mut buf).map_err(|e| e.to_string())?;
        let val: Value = serde_json::from_slice(&buf).map_err(|e| e.to_string())?;
        Ok((op, val))
    }

    pub fn set_activity(&mut self, activity: Option<Value>) -> Result<(), String> {
        self.nonce_counter += 1;
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis();
        let nonce = format!("{ts}-{}", self.nonce_counter);

        let mut args = json!({ "pid": std::process::id() });
        if let Some(act) = activity {
            args["activity"] = act;
        }
        let payload = json!({
            "cmd": "SET_ACTIVITY",
            "args": args,
            "nonce": nonce,
        });

        if let Err(e) = self.send(1, &payload) {
            self.close();
            return Err(e);
        }
        match self.recv() {
            Ok((_, resp)) => {
                if resp.get("evt").and_then(|v| v.as_str()) == Some("ERROR") {
                    let msg = resp
                        .pointer("/data/message")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Unknown Discord error");
                    return Err(msg.to_string());
                }
                Ok(())
            }
            Err(e) => {
                self.close();
                Err(e)
            }
        }
    }

    pub fn close(&mut self) {
        self.pipe = None;
    }
}

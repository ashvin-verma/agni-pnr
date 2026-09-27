use anyhow::{bail, Context, Result};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::Duration;

const RCON_LOGIN: i32 = 3;
const RCON_COMMAND: i32 = 2;
pub struct RconClient {
    stream: TcpStream,
    request_id: i32,
}

impl RconClient {
    pub fn connect(addr: &str, password: &str) -> Result<Self> {
        let stream = TcpStream::connect(addr)
            .context(format!("failed to connect to MCHPRS RCON at {}", addr))?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(5)))?;

        let mut client = Self {
            stream,
            request_id: 0,
        };
        let resp = client.send_raw(RCON_LOGIN, password)?;
        if resp.id == -1 {
            bail!("RCON authentication failed");
        }
        log::info!("connected to MCHPRS RCON at {}", addr);
        Ok(client)
    }

    pub fn command(&mut self, cmd: &str) -> Result<String> {
        let resp = self.send_raw(RCON_COMMAND, cmd)?;
        Ok(resp.payload)
    }

    fn send_raw(&mut self, packet_type: i32, payload: &str) -> Result<RconResponse> {
        self.request_id += 1;
        let id = self.request_id;

        let payload_bytes = payload.as_bytes();
        let length = 4 + 4 + payload_bytes.len() + 2; // id + type + payload + 2 null terminators

        let mut packet = Vec::with_capacity(4 + length);
        packet.extend_from_slice(&(length as i32).to_le_bytes());
        packet.extend_from_slice(&id.to_le_bytes());
        packet.extend_from_slice(&packet_type.to_le_bytes());
        packet.extend_from_slice(payload_bytes);
        packet.push(0);
        packet.push(0);

        self.stream.write_all(&packet)?;
        self.stream.flush()?;

        let mut len_buf = [0u8; 4];
        self.stream.read_exact(&mut len_buf)?;
        let resp_len = i32::from_le_bytes(len_buf) as usize;

        let mut resp_buf = vec![0u8; resp_len];
        self.stream.read_exact(&mut resp_buf)?;

        let resp_id = i32::from_le_bytes([resp_buf[0], resp_buf[1], resp_buf[2], resp_buf[3]]);
        let resp_type = i32::from_le_bytes([resp_buf[4], resp_buf[5], resp_buf[6], resp_buf[7]]);
        let resp_payload = if resp_len > 10 {
            String::from_utf8_lossy(&resp_buf[8..resp_len - 2]).to_string()
        } else {
            String::new()
        };

        Ok(RconResponse {
            id: resp_id,
            response_type: resp_type,
            payload: resp_payload,
        })
    }
}

struct RconResponse {
    id: i32,
    #[allow(dead_code)]
    response_type: i32,
    payload: String,
}

use super::*;

#[derive(Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Profile {
    #[serde(flatten)]
    pub base: Connection,
    #[serde(default)]
    pub cluster: bool,
    #[serde(default)]
    pub ssh: Option<Ssh>,
}
impl std::ops::Deref for Profile {
    type Target = Connection;
    fn deref(&self) -> &Connection {
        &self.base
    }
}
impl std::ops::DerefMut for Profile {
    fn deref_mut(&mut self) -> &mut Connection {
        &mut self.base
    }
}

#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(super) struct Ssh {
    host: String,
    user: String,
    port: u16,
    local_port: u16,
    #[serde(default)]
    identity: String,
}
fn valid_host(s: &str) -> bool {
    (!s.is_empty()
        && s.len() <= 253
        && !s.starts_with('-')
        && s.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b".-_".contains(&c)))
        || s.parse::<std::net::Ipv6Addr>().is_ok()
}
impl Ssh {
    pub fn validate(&self, target: &str) -> Result<(), String> {
        if !valid_host(&self.host)
            || !valid_host(target)
            || self.user.is_empty()
            || self.user.starts_with('-')
            || !self
                .user
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
            || self.port == 0
            || self.local_port < 1024
            || (!self.identity.is_empty()
                && (!self.identity.starts_with('/')
                    || self.identity.contains(['%', '$'])
                    || self.identity.chars().any(char::is_control)))
        {
            return Err(localized("请检查 SSH 主机、用户名、端口及密钥绝对路径。本地端口至少为 1024。","Check SSH host, user, ports and absolute identity path. Local port must be at least 1024.").into());
        }
        Ok(())
    }
    fn command(&self, c: &Connection) -> Command {
        let target = if c.host.contains(':') {
            format!("[{}]", c.host)
        } else {
            c.host.clone()
        };
        let mut cmd = Command::new("ssh");
        for arg in [
            "-F",
            "none",
            "-N",
            "-T",
            "-v",
            "-o",
            "BatchMode=yes",
            "-o",
            "StrictHostKeyChecking=yes",
            "-o",
            "ExitOnForwardFailure=yes",
            "-o",
            "ConnectTimeout=7",
            "-o",
            "ServerAliveInterval=20",
            "-o",
            "ServerAliveCountMax=2",
            "-o",
            "ForwardAgent=no",
        ] {
            cmd = cmd.arg(arg);
        }
        if !self.identity.is_empty() {
            cmd = cmd
                .arg("-o")
                .arg("IdentitiesOnly=yes")
                .arg("-i")
                .arg(&self.identity);
        }
        cmd.arg("-L")
            .arg(&format!(
                "127.0.0.1:{}:{}:{}",
                self.local_port, target, c.port
            ))
            .arg("-p")
            .arg(&self.port.to_string())
            .arg("-l")
            .arg(&self.user)
            .arg(&self.host)
    }
    fn start(&self, c: &Connection) -> Result<host::Child, String> {
        self.validate(&c.host)?;
        let child = host::start(&self.command(c), None).map_err(|_| {
            localized(
                "请授权 process:ssh 并选择本机 OpenSSH。",
                "Allow process:ssh and select OpenSSH.",
            )
        })?;
        let mut log = String::new();
        // Never probe an unrelated service if the requested port was already occupied.
        for _ in 0..90 {
            let chunk = child.wait(100).map_err(host_error)?;
            log.push_str(&chunk.stderr);
            if chunk.status.is_some() || log.len() > 131072 {
                break;
            }
            if log.contains(&format!(
                "Local forwarding listening on 127.0.0.1 port {}.",
                self.local_port
            )) && log.contains("Entering interactive session")
            {
                return Ok(child);
            }
        }
        let _ = child.kill();
        Err(localized(
            "SSH 隧道未建立。请检查主机指纹、密钥、转发权限和本地端口占用。",
            "SSH failed. Check known hosts, identity, forwarding permissions and local port.",
        )
        .into())
    }
}

type Endpoint = (String, u16);
#[derive(Default)]
pub(super) struct Topology {
    nodes: Vec<Endpoint>,
    ranges: Vec<(u16, u16, usize)>,
}
fn invalid() -> String {
    localized(
        "集群槽位信息无效或不完整，请检查集群后重新连接。",
        "Invalid or incomplete cluster slot map. Check the cluster and reconnect.",
    )
    .into()
}
fn slot(key: &str) -> u16 {
    let tag = key
        .split_once('{')
        .and_then(|(_, s)| s.split_once('}'))
        .map(|(s, _)| s)
        .filter(|s| !s.is_empty())
        .unwrap_or(key);
    let mut crc = 0u16;
    for b in tag.bytes() {
        crc ^= (b as u16) << 8;
        for _ in 0..8 {
            crc = if crc & 0x8000 != 0 {
                (crc << 1) ^ 0x1021
            } else {
                crc << 1
            };
        }
    }
    crc % 16384
}
impl Topology {
    fn parse(value: &Value, seed: &str) -> Result<Self, String> {
        let mut map = Self::default();
        for row in value.as_array().ok_or_else(invalid)? {
            let bound = |v: &Value| {
                v.as_u64()
                    .filter(|n| *n < 16384)
                    .map(|n| n as u16)
                    .ok_or_else(invalid)
            };
            let (lo, hi) = (bound(&row[0])?, bound(&row[1])?);
            let name = match &row[2][0] {
                Value::Null => seed,
                Value::String(s) if s.is_empty() => seed,
                Value::String(s) => s,
                _ => return Err(invalid()),
            };
            let port = row[2][1]
                .as_u64()
                .filter(|n| (1..=65535).contains(n))
                .ok_or_else(invalid)? as u16;
            if lo > hi || !valid_host(name) {
                return Err(invalid());
            }
            let endpoint = (name.to_string(), port);
            let idx = map
                .nodes
                .iter()
                .position(|x| *x == endpoint)
                .unwrap_or_else(|| {
                    map.nodes.push(endpoint);
                    map.nodes.len() - 1
                });
            map.ranges.push((lo, hi, idx));
        }
        map.ranges.sort_unstable();
        let mut next = 0;
        for &(lo, hi, _) in &map.ranges {
            if next != lo {
                return Err(invalid());
            }
            next = hi + 1;
        }
        if next != 16384 {
            return Err(invalid());
        }
        Ok(map)
    }
    pub fn count(&self) -> usize {
        self.nodes.len()
    }
    pub fn route(&self, c: &mut Connection, key: &str) -> Result<(), String> {
        let n = slot(key);
        let idx = self
            .ranges
            .iter()
            .find(|(lo, hi, _)| (*lo..=*hi).contains(&n))
            .ok_or_else(invalid)?
            .2;
        self.apply(c, idx)
    }
    fn apply(&self, c: &mut Connection, idx: usize) -> Result<(), String> {
        let (host, port) = self.nodes.get(idx).ok_or_else(invalid)?;
        c.host = host.clone();
        c.port = *port;
        Ok(())
    }
    pub fn scan(&self, c: &mut Connection, cursor: &str) -> Result<(usize, String), String> {
        let (index, offset) = cursor.split_once(':').unwrap_or(("0", cursor));
        let idx = index.parse().map_err(|_| invalid())?;
        if offset.parse::<u64>().is_err() {
            return Err(invalid());
        }
        self.apply(c, idx)?;
        Ok((idx, offset.to_string()))
    }
    pub fn advance(&self, idx: usize, next: &str) -> String {
        if next != "0" {
            format!("{idx}:{next}")
        } else if idx + 1 < self.nodes.len() {
            format!("{}:0", idx + 1)
        } else {
            "0".into()
        }
    }
}

pub(super) struct Session {
    pub profile: Profile,
    tunnel: Option<host::Child>,
    pub topology: Option<Topology>,
}
impl Session {
    pub fn start(profile: Profile) -> Result<Self, String> {
        let tunnel = if let Some(ssh) = &profile.ssh {
            host::log(
                LogLevel::Debug,
                &format!("SSH begin id={} local_port={}", profile.id, ssh.local_port),
            );
            let opened = ssh.start(&profile);
            host::log(
                LogLevel::Debug,
                &format!("SSH end id={} ready={}", profile.id, opened.is_ok()),
            );
            Some(opened?)
        } else {
            None
        };
        Ok(Self {
            profile,
            tunnel,
            topology: None,
        })
    }
    pub fn discover(&mut self) -> Result<(), String> {
        let slots = call_json(&self.profile, 0, &["CLUSTER", "SLOTS"])?;
        let map = Topology::parse(&slots, &self.profile.host)?;
        let names = map
            .nodes
            .iter()
            .map(|(h, p)| format!("{h}:{p}"))
            .collect::<Vec<_>>()
            .join("\n");
        if names.len() > 15000 {
            return Err(invalid());
        }
        let note = localized(
            "将使用当前连接凭据访问下列主节点。请核实全部地址后确认。",
            "Verify every primary before using this connection’s credentials:",
        );
        if !host::confirm("Redis Cluster", &format!("{note}\n{names}")).map_err(host_error)? {
            return Err(localized("已取消集群连接。", "Cluster connection cancelled.").into());
        }
        self.topology = Some(map);
        Ok(())
    }
    pub fn endpoint(&self) -> Result<Connection, String> {
        let mut c = self.profile.base.clone();
        if let Some(s) = &self.profile.ssh {
            if self
                .tunnel
                .as_ref()
                .ok_or_else(invalid)?
                .poll(65536)
                .map_err(host_error)?
                .status
                .is_some()
            {
                return Err(localized(
                    "SSH 隧道已断开，请重新连接。",
                    "SSH tunnel closed. Reconnect.",
                )
                .into());
            }
            c.host = "127.0.0.1".into();
            c.port = s.local_port;
        }
        Ok(c)
    }
}

use super::*;
use std::{process::Stdio, time::Duration};
use tokio::{
    process::{Child, Command},
    sync::{Mutex, Semaphore},
};

pub(crate) struct Client {
    host: String,
    demo: bool,
    key: Option<String>,
    slots: Semaphore,
    idle: Mutex<Vec<Channel>>,
    sync: Mutex<Option<Channel>>,
    /// Chats the desktop saved, until the first sync uses them.
    saved: std::sync::Mutex<Vec<Value>>,
}

struct Channel {
    last_used: std::time::Instant,
    baseline: Value,
    process: Option<Child>,
    input: BufReader<Box<dyn AsyncRead + Unpin + Send>>,
    output: Box<dyn AsyncWrite + Unpin + Send>,
}

impl Client {
    pub(crate) async fn call_channel(&self) -> Result<tokio::io::DuplexStream> {
        let mut channel = self.connect(false, &mut None).await?;
        write_message(
            &mut channel.output,
            &json!({"method":"brazap/direct-call/1"}),
        )
        .await?;
        let (pipe, mut socket) = tokio::io::duplex(32768);
        tokio::spawn(async move {
            let _ssh = channel.process;
            let (mut read, mut write) = tokio::io::split(&mut socket);
            tokio::select! {
                _=tokio::io::copy(&mut read,&mut channel.output)=>{},
                _=tokio::io::copy(&mut channel.input,&mut write)=>{},
            }
        });
        Ok(pipe)
    }
    pub(crate) fn new(host: &str, config: &Config) -> Result<Self> {
        Ok(Self {
            host: host.into(),
            demo: config.demo,
            key: host
                .starts_with("wss://")
                .then(|| crate::ipc::devices::credential(config, false))
                .transpose()?,
            slots: Semaphore::new(5),
            idle: Mutex::default(),
            sync: Mutex::default(),
            saved: Default::default(),
        })
    }

    pub(crate) fn resume(&self, chats: Vec<Value>) {
        if let Ok(mut saved) = self.saved.lock() {
            *saved = chats;
        }
    }

    /// A new WSS link carries `first` with the credentials and takes it.
    async fn connect(&self, sync: bool, first: &mut Option<Vec<u8>>) -> Result<Channel> {
        while let Some(mut channel) = if sync {
            self.sync.lock().await.take()
        } else {
            self.idle.lock().await.pop()
        } {
            // Proxies often drop unused RPC sockets after one minute. Retire
            // them before the next mutation rather than replaying a failed send.
            if self.key.is_some() && !sync && channel.last_used.elapsed() > Duration::from_secs(45)
            {
                continue;
            }
            if channel
                .process
                .as_mut()
                .map(|p| p.try_wait())
                .transpose()?
                .flatten()
                .is_none()
            {
                return Ok(channel);
            }
        }
        let mut channel = if let Some(key) = &self.key {
            let stream = if let Some(request) = first.take() {
                crate::ipc::socket::connect_with(&self.host, self.demo, key, &request).await?
            } else {
                crate::ipc::socket::connect(&self.host, self.demo, key, None).await?
            };
            let (input, output) = tokio::io::split(stream);
            Channel {
                last_used: std::time::Instant::now(),
                baseline: Value::Null,
                process: None,
                input: BufReader::new(Box::new(input)),
                output: Box::new(output),
            }
        } else {
            let mut ssh = Command::new("ssh");
            ssh.args([
                "-T",
                "-a",
                "-x",
                "-oBatchMode=yes",
                "-oStrictHostKeyChecking=yes",
                "-oClearAllForwardings=yes",
                "-oConnectTimeout=8",
                "-oServerAliveInterval=15",
                "-oServerAliveCountMax=3",
                "--",
                &self.host,
                "brazap",
                "--bridge",
            ]);
            if self.demo {
                ssh.arg("--demo");
            }
            #[cfg(windows)]
            ssh.creation_flags(0x08000000); // CREATE_NO_WINDOW
            let mut process = ssh
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .context("Start OpenSSH")?;
            let input = process.stdout.take().context("SSH stdout")?;
            let output = process.stdin.take().context("SSH stdin")?;
            Channel {
                last_used: std::time::Instant::now(),
                baseline: Value::Null,
                process: Some(process),
                input: BufReader::new(Box::new(input)),
                output: Box::new(output),
            }
        };
        let hello = read_message(&mut channel.input)
            .await?
            .context("Brazap bridge did not start")?;
        ensure!(
            hello["server"] == true
                && hello["protocol"] == BRIDGE_VERSION
                && hello["demo"] == self.demo,
            "Incompatible Brazap server or profile"
        );
        Ok(channel)
    }

    pub(crate) async fn request(
        &self,
        method: &str,
        mut params: Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let direction = transfer(method, &params)?;
        let path = if direction != Transfer::None {
            Some(std::path::PathBuf::from(
                params["arguments"]["path"]
                    .take()
                    .as_str()
                    .context("Missing local file")?,
            ))
        } else {
            None
        };
        let mut header = json!({"method":method,"params":params,"zlib":true});
        let sync = method == "brazap/sync";
        if sync {
            // Older servers ignore this and send one position per row.
            header["params"]["runs"] = json!(true);
        }
        let _slot = if sync {
            None
        } else {
            Some(self.slots.acquire().await?)
        };
        // Only the first sync tries this. Any later attempt is a plain, full one.
        let saved = match self.saved.lock() {
            Ok(mut saved) if sync => std::mem::take(&mut *saved),
            _ => Vec::new(),
        };
        let mut first = None;
        if !saved.is_empty() {
            header["params"]["known"] = json!(delta::known(&saved));
            let mut bytes = serde_json::to_vec(&header)?;
            bytes.push(b'\n');
            first = Some(bytes);
        }
        let mut resumed = first.is_some();
        let mut channel = tokio::time::timeout(Duration::from_secs(12), async {
            match self.connect(sync, &mut first).await {
                Err(error) if error.is::<crate::ipc::socket::NoVerdict>() => {
                    resumed = false;
                    self.connect(sync, &mut None).await
                }
                result => result,
            }
        })
        .await??;
        let sent = resumed && first.is_none();
        if resumed {
            channel.baseline = json!({"chats":saved});
        } else if sync && let Some(params) = header["params"].as_object_mut() {
            params.remove("known");
        }
        let exchange = async {
            if let Some(path) = &path
                && direction == Transfer::Upload
            {
                let mut file = tokio::fs::File::open(path).await?;
                let metadata = file.metadata().await?;
                ensure!(metadata.is_file(), "Choose a file to attach");
                let filename = path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .context("Missing upload name")?;
                header["filename"] = json!(filename);
                header["length"] = json!(metadata.len());
                write_message(&mut channel.output, &header).await?;
                copy_exact(&mut file, &mut channel.output, metadata.len()).await?;
            } else if !sent {
                write_message(&mut channel.output, &header).await?;
            }
            let mut reply = read_message(&mut channel.input)
                .await?
                .context("Brazap connection closed")?;
            if let Some(error) = reply["error"].as_str() {
                return Err(crate::ipc::RemoteRejection(error.into()).into());
            }
            if let Some(length) = reply["zlib"].as_u64() {
                reply["result"] = delta::inflate(&mut channel.input, length).await?;
            }
            if sync {
                let change = reply["result"]["snapshot"].take();
                if !change.is_null() {
                    delta::apply(&mut channel.baseline, change)?;
                    reply["result"]["snapshot"] = channel.baseline.clone();
                }
            }
            ensure!(reply.get("result").is_some(), "Missing bridge result");
            if let Some(path) = &path
                && direction == Transfer::Download
            {
                let length = reply["length"].as_u64().context("Missing download size")?;
                let parent = path
                    .parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new("."));
                let (file, temp) = tempfile::NamedTempFile::new_in(parent)?.into_parts();
                let mut file = tokio::fs::File::from_std(file);
                copy_exact(&mut channel.input, &mut file, length).await?;
                drop(file);
                temp.persist(path)?;
            }
            let mut result = reply["result"].take();
            if method == "brazap/devices"
                && let Some(key) = &self.key
            {
                result["current"] = json!(crate::ipc::devices::fingerprint(key));
            }
            Ok(result)
        };
        // Dropping a cancelled/failed exchange kills its channel. Never put
        // partially read bytes back in the pool or retry a mutation.
        let result = match timeout {
            Some(limit) if direction == Transfer::None => {
                tokio::time::timeout(limit, exchange).await??
            }
            _ => exchange.await?,
        };
        channel.last_used = std::time::Instant::now();
        if sync {
            *self.sync.lock().await = Some(channel);
        } else {
            self.idle.lock().await.push(channel);
        }
        Ok(result)
    }
}

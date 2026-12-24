use super::*;
use crate::{ipc::Remote, settings::CallSettings};
use engine::Engine;
use serde_json::Value;
use std::sync::{Mutex as StdMutex, Weak};
use tokio::sync::mpsc;

struct Active {
    id: String,
    controls: mpsc::Sender<Desktop>,
    audio: Weak<media::Audio>,
    video: Weak<video::Video>,
}

#[derive(Default)]
pub(crate) struct DesktopCalls {
    current: StdMutex<Option<Active>>,
    last_owner: StdMutex<Option<String>>,
    settings: StdMutex<CallSettings>,
}
impl DesktopCalls {
    fn active(&self) -> std::sync::MutexGuard<'_, Option<Active>> {
        self.current.lock().unwrap_or_else(|e| e.into_inner())
    }
    fn settings(&self) -> CallSettings {
        self.settings
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }
    /// Keeps this computer's device choices and applies them to its call.
    pub fn configure(&self, settings: CallSettings) {
        *self.settings.lock().unwrap_or_else(|e| e.into_inner()) = settings.clone();
        if let Some(active) = self.active().as_ref() {
            if let Some(audio) = active.audio.upgrade() {
                audio.select(&settings);
            }
            if let Some(video) = active.video.upgrade() {
                video.select(&settings.camera);
            }
        }
    }
    pub fn status(&self, id: &str, demo: bool) -> Option<CallStatus> {
        let active = self.active();
        let active = active.as_ref().filter(|a| a.id == id)?;
        let video = active.video.upgrade();
        if demo {
            let camera = video.as_ref().is_some_and(|v| !v.camera_stopped());
            let video = video.as_ref();
            return Some(CallStatus {
                sending: video.and_then(|v| v.flow(true)),
                receiving: video.and_then(|v| v.flow(false)),
                ..CallStatus::demo(&self.settings(), camera)
            });
        }
        Some(CallStatus::read(
            active.audio.upgrade().as_deref(),
            video.as_deref(),
        ))
    }
    pub fn observe(&self, snapshot: &mut Option<LiveCall>) {
        let Some(call) = snapshot else { return };
        let owner = self
            .last_owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            == Some(&call.id);
        if call.ended() && !owner {
            *snapshot = None;
        } else if !owner && call.phase != "ringing" {
            call.phase = "elsewhere".into();
            call.camera = false;
            call.peer_camera = false;
        } else if owner
            && call.camera
            && let Some(video) = self.active().as_ref().and_then(|a| a.video.upgrade())
        {
            // The server only knows whether the camera was missing at first.
            call.camera_fallback = video.is_black();
        }
    }
    pub fn preview(&self, id: &str, local: bool, after: u64) -> Option<PreviewFrame> {
        self.active()
            .as_ref()
            .filter(|a| a.id == id)?
            .video
            .upgrade()?
            .preview(local, after)
    }
    pub async fn action(
        &self,
        remote: &Remote,
        name: &str,
        args: Value,
        demo: bool,
        accepted: impl FnOnce(String),
    ) -> Result<()> {
        let video = args["video"] == true;
        let id = args["id"].as_str().unwrap_or_default();
        let request = match name {
            "start_call" => {
                Desktop::Start(args["chat"].as_str().context("Missing chat")?.into(), video)
            }
            "answer_call" => Desktop::Answer(id.into(), video),
            "dismiss_call" => {
                remote.call(name, args).await?;
                return Ok(());
            }
            "end_call" | "mute_call" | "camera_call" => {
                if let Some(active) = self.active().as_ref().filter(|a| a.id == id) {
                    let msg = match name {
                        "mute_call" => Desktop::Mute(args["muted"] == true),
                        "camera_call" => Desktop::Camera(args["enabled"] == true, false),
                        _ => Desktop::End,
                    };
                    active
                        .controls
                        .try_send(msg)
                        .map_err(|_| anyhow::anyhow!("Call unavailable"))?;
                    return Ok(());
                }
                ensure!(name == "end_call", "Call on another device");
                Desktop::Decline(id.into())
            }
            _ => anyhow::bail!("Unknown call command"),
        };
        let mut pipe = remote.call_channel().await?;
        send(&mut pipe, &request).await?;
        let (input, mut out) = tokio::io::split(pipe);
        let mut input = tokio::io::BufReader::new(input);
        let mut frame = Frame::default();
        let response =
            tokio::time::timeout(Duration::from_secs(15), frame.recv(&mut input)).await??;
        if matches!(request, Desktop::Decline(_)) {
            ensure!(
                matches!(response, Server::Ended),
                "Call is no longer ringing"
            );
            return Ok(());
        }
        let Server::Granted(call_id, camera) = response else {
            anyhow::bail!("Call is no longer available")
        };
        ensure!(!camera || video, "Camera was not requested");
        ensure!(id.is_empty() || id == call_id, "Unexpected call");
        let (controls, mut commands) = mpsc::channel(8);
        {
            let mut state = self.active();
            ensure!(state.is_none(), "Another call is already in progress");
            *state = Some(Active {
                // Remember ownership through the terminal snapshot; observers
                // only need the entry in their shared call history.
                id: call_id.clone(),
                controls,
                audio: Weak::new(),
                video: Weak::new(),
            });
            *self.last_owner.lock().unwrap_or_else(|e| e.into_inner()) = Some(call_id.clone());
        }
        accepted(call_id);
        let result = async {
            let prepare = async {
                let settings = self.settings();
                let audio = if demo {
                    None
                } else {
                    Some(Arc::new(media::Audio::start(&settings).await?))
                };
                let video = if camera {
                    Some(Arc::new(video::Video::start(demo, settings.camera).await?))
                } else {
                    None
                };
                Ok::<_, anyhow::Error>((audio, video))
            };
            let (audio, video) = tokio::select! {
                r=prepare=>r?,
                _=commands.recv()=>return hang_up(&mut input,&mut out,&mut frame).await,
                msg=frame.recv::<Server>(&mut input)=>match msg?{
                    Server::Ended=>return Ok(()),
                    _=>anyhow::bail!("Call cancelled"),
                },
            };
            if let Some(active) = self.active().as_mut() {
                active.audio = audio.as_ref().map(Arc::downgrade).unwrap_or_default();
            }
            self.set_video(video.as_ref());
            // A device chosen while these were opening.
            self.configure(self.settings());
            send(
                &mut out,
                &Desktop::Ready(video.as_ref().is_some_and(|v| v.is_black())),
            )
            .await?;
            if let Exit::Local(mut frame) = self
                .drive(audio, video, demo, &mut commands, &mut input, &mut out)
                .await?
            {
                // The driver and all devices are dropped before the network wait.
                hang_up(&mut input, &mut out, &mut frame).await?;
            }
            Ok(())
        }
        .await;
        *self.active() = None;
        result
    }

    fn set_video(&self, video: Option<&Arc<video::Video>>) {
        if let Some(active) = self.active().as_mut() {
            active.video = video.map(Arc::downgrade).unwrap_or_default();
        }
    }

    async fn drive(
        &self,
        audio: Option<Arc<media::Audio>>,
        mut camera: Option<Arc<video::Video>>,
        demo: bool,
        commands: &mut mpsc::Receiver<Desktop>,
        input: &mut (impl AsyncBufRead + Unpin),
        out: &mut (impl AsyncWrite + Unpin),
    ) -> Result<Exit> {
        let mut frame = Frame::default();
        let mut engine: Option<Engine> = None;
        let mut dialed = false;
        let mut ping = tokio::time::interval(Duration::from_secs(8));
        let mut devices = tokio::time::interval(Duration::from_millis(100));
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        let mut opening = tokio::task::JoinSet::new();
        let mut sending = camera.is_some();
        loop {
            tokio::select! {
                _=tokio::time::sleep_until(deadline)=>anyhow::bail!("Call link lost"),
                _=ping.tick()=>send(out,&Desktop::Ping).await?,
                _=devices.tick()=>{
                    if let Some(error)=audio.as_ref().and_then(|a|a.error()).or_else(||camera.as_ref().and_then(|c|c.error())){anyhow::bail!(error);}
                    if let Some(e)=&engine && camera.as_ref().is_some_and(|c|c.needs_keyframe()){e.request_frame();}
                }
                cmd=commands.recv()=>match cmd.context("Call closed")?{
                    Desktop::End=>return Ok(Exit::Local(frame)),
                    Desktop::Mute(muted)=>{
                        if let Some(audio)=&audio{audio.mute(muted);}
                        send(out,&Desktop::Mute(muted)).await?;
                    }
                    Desktop::Camera(false,_)=>{
                        sending=false;
                        opening.abort_all();
                        if let Some(v)=&camera{v.stop_camera();}
                        if let Some(e)=&mut engine{e.camera(None);}
                        send(out,&Desktop::Camera(false,false)).await?;
                    }
                    Desktop::Camera(true,_) if opening.is_empty() && !sending=>{
                        let old=camera.clone();
                        let choice=self.settings().camera;
                        opening.spawn(async move{
                            tokio::time::timeout(Duration::from_secs(3),async{
                                while old.as_ref().is_some_and(|v|!v.camera_stopped()){tokio::time::sleep(Duration::from_millis(25)).await;}
                            }).await?;
                            video::Video::start(demo,choice).await
                        });
                    }
                    _=>{}
                },
                Some(result)=opening.join_next(),if !opening.is_empty()=>{
                    let device=Arc::new(result??);
                    send(out,&Desktop::Camera(true,device.is_black())).await?;
                    camera=Some(device);
                    self.set_video(camera.as_ref());
                }
                event=engine_event(&mut engine,dialed),if engine.is_some()=>match event?{
                    Event::Dialed=>{dialed=true;send(out,&Desktop::Dialed).await?;}
                    Event::Picture(pic)=>if let Some(c)=&camera{c.deliver(pic);},
                    Event::Media(MediaEvent::MediaConnected)=>send(out,&Desktop::Connected).await?,
                    Event::Media(MediaEvent::VideoKeyframeNeeded)=>if let Some(c)=&camera{c.keyframe();},
                    Event::Media(MediaEvent::Closed(_)|MediaEvent::RelayAllocateFailed(_)|MediaEvent::RelayAllocateTimedOut|MediaEvent::RelayReconnectTimedOut)=>anyhow::bail!("Call media failed"),
                    _=>{}
                },
                msg=frame.recv(input)=>{
                    deadline=tokio::time::Instant::now()+Duration::from_secs(25);
                    match msg?{
                        Server::Ended=>return Ok(Exit::Peer),
                        Server::Pong=>{},
                        Server::Failed|Server::Denied=>anyhow::bail!("Could not connect the call. Please try again."),
                        Server::Open(setup)=>{
                            ensure!(engine.is_none() && !demo,"Unexpected media setup");
                            let mut e=Engine::start(*setup,audio.as_deref().context("Audio unavailable")?)?;
                            if sending{e.camera(camera.as_deref());}
                            engine=Some(e);
                        }
                        Server::Camera(enabled)=>{
                            sending=enabled;
                            if enabled && let Some(e)=&mut engine{e.camera(camera.as_deref());}
                        }
                        msg=>{
                            if matches!(msg,Server::Disable(false)|Server::StopCamera){
                                sending=false;
                                if let Some(c)=&camera{c.stop_camera();}
                                if let Some(e)=&mut engine{e.camera(None);}
                            }
                            engine.as_ref().context("No media")?.command(msg)?;
                        }
                    }
                }
            }
        }
    }
}

enum Exit {
    Local(Frame),
    Peer,
}

// Closing the duplex immediately after write can race the WSS/SSH pumps.
// Keep both halves alive until the server has consumed End.
async fn hang_up(
    input: &mut (impl AsyncBufRead + Unpin),
    out: &mut (impl AsyncWrite + Unpin),
    frame: &mut Frame,
) -> Result<()> {
    send(out, &Desktop::End).await?;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match frame.recv(input).await? {
                Server::Ended => return Ok(()),
                Server::Failed | Server::Denied => anyhow::bail!("Call failed"),
                _ => continue,
            }
        }
    })
    .await?
}

enum Event {
    Dialed,
    Picture(VideoFrame),
    Media(MediaEvent),
}
async fn engine_event(engine: &mut Option<Engine>, dialed: bool) -> Result<Event> {
    let engine = engine.as_mut().context("No engine")?;
    tokio::select! {
        biased;
        done=engine.driver.join_next()=>{
            let result=done.context("No driver")??;
            result.map_err(|_|anyhow::anyhow!("Could not connect the call. Please try again."))?;
            anyhow::bail!("Relay closed")
        }
        r=engine.dialed.recv(),if !dialed=>{r?;Ok(Event::Dialed)}
        e=engine.events.recv()=>Ok(Event::Media(e?)),
        p=engine.pictures.recv()=>Ok(Event::Picture(p?)),
    }
}

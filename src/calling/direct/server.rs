use super::*;
use resident_session::ResidentMediaSession;
use std::{
    collections::HashMap,
    sync::{Mutex as StdMutex, Weak},
};
use tokio::sync::oneshot;

// The unused PCM port is a unique capability, not a FIFO for media. Matching
// it prevents a late relay response ever being delivered to a newer call.
struct Route {
    source: queue::Receiver<Vec<i16>>,
    open: oneshot::Sender<Opening>,
}
struct Opening {
    spec: MediaSessionSpec,
    ctx: MediaOpenContext,
    session: Arc<ResidentMediaSession>,
    dialed: oneshot::Sender<()>,
}
#[derive(Default)]
pub(crate) struct Backend {
    sessions: StdMutex<HashMap<MediaSessionKey, Weak<ResidentMediaSession>>>,
    route: StdMutex<Option<Route>>,
}
#[async_trait::async_trait]
impl VoipMediaBackend for Backend {
    fn reserve(&self, key: &MediaSessionKey, _: CallDirection) -> Arc<dyn VoipMediaSession> {
        let session = ResidentMediaSession::new();
        let mut map = self.sessions.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, weak| weak.strong_count() > 0);
        map.insert(key.clone(), Arc::downgrade(&session));
        session
    }
    async fn open(
        &self,
        spec: MediaSessionSpec,
        ctx: MediaOpenContext,
    ) -> Result<(), MediaSetupError> {
        let MediaAudioPorts::Pcm { source, .. } = &ctx.audio else {
            return Err(MediaSetupError::UnsupportedPcmAudio);
        };
        if spec.group.is_some()
            || ctx.group_epoch.is_some()
            || spec.audio.format != MediaAudioFormat::OPUS_16KHZ_60MS
        {
            return Err(MediaSetupError::UnsupportedPcmAudio);
        }
        let session = self
            .sessions
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&spec.key)
            .and_then(|s| s.upgrade())
            .ok_or(MediaSetupError::NoBackend)?;
        let route = self
            .route
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take_if(|r| r.source.same_channel(&source.frames()))
            .ok_or(MediaSetupError::NoBackend)?;
        session.install_video_sender(ctx.video_channels.control_sender.clone());
        let (dialed, wait) = oneshot::channel();
        route
            .open
            .send(Opening {
                spec,
                ctx,
                session,
                dialed,
            })
            .map_err(|_| MediaSetupError::NoBackend)?;
        tokio::time::timeout(Duration::from_secs(28), wait)
            .await
            .map_err(|_| MediaSetupError::Connect("Desktop relay timeout".into()))?
            .map_err(|_| MediaSetupError::NoBackend)
    }
}

fn opus(codec: MediaAudioCodec) -> bool {
    codec == MediaAudioCodec::Opus
}
impl From<MediaSessionSpec> for Setup {
    fn from(s: MediaSessionSpec) -> Self {
        Self {
            call_id: s.key.call_id,
            generation: s.key.generation,
            incoming: s.direction == CallDirection::Incoming,
            self_lid: s.self_lid,
            peer_lid: s.peer_lid,
            call_key: s.call_key,
            ssrc: s.ssrc,
            relay_token: s.relay_token,
            auth_token: s.auth_token,
            relay_ip: s.relay_ip,
            relay_port: s.relay_port,
            integrity_key: s.integrity_key,
            warp_mi_tag_len: s.warp_mi_tag_len,
            enable_media: s.enable_media,
            enable_video: s.enable_video,
            enable_sframe: s.enable_sframe,
            initial_opus: None,
        }
    }
}

// Signal the presence of endpoints to the facade. The real source and sink
// live on the answering desktop; these ports never carry a frame.
fn video_ports() -> (queue::Receiver<Vec<u8>>, queue::Sender<VideoFrame>) {
    (queue::bounded(1).1, queue::bounded(1).0)
}
impl Service {
    pub(crate) async fn serve_direct_call(
        self: &Arc<Self>,
        stream: tokio::io::BufReader<tokio::net::TcpStream>,
    ) -> Result<()> {
        let (input, mut output) = tokio::io::split(stream);
        let mut input = tokio::io::BufReader::new(input);
        let mut frame = Frame::default();
        let request =
            tokio::time::timeout(Duration::from_secs(12), frame.recv(&mut input)).await??;
        if let Desktop::Decline(id) = request {
            let result = self.end_session(&id, true, None).await;
            return send(
                &mut output,
                if result.is_ok() {
                    &Server::Ended
                } else {
                    &Server::Denied
                },
            )
            .await;
        }
        let Ok((id, video, mut cancel)) = self.claim(request).await else {
            return send(&mut output, &Server::Denied).await;
        };
        let result = async {
            send(&mut output, &Server::Granted(id.clone(), video)).await?;
            let black=tokio::select!{
                _=cancel.changed()=>return Ok(()),
                result=tokio::time::timeout(Duration::from_secs(30),frame.recv(&mut input))=>match result??{
                    Desktop::Ready(black)=>black,
                    Desktop::End=>return Ok(()),
                    _=>anyhow::bail!("Desktop cancelled")
                }
            };
            self.run_owner(&id, video, black, cancel, &mut input, &mut output)
                .await
        }
        .await;
        // The only exit after claiming a session. Also runs on socket loss,
        // device revocation and protocol errors, even during relay setup.
        if result.is_err() {
            let _ = send(&mut output, &Server::Failed).await;
        } else {
            let _ = send(&mut output, &Server::Ended).await;
        }
        let error = result
            .is_err()
            .then(|| "Could not connect the call. Please try again.".to_string());
        let _ = self.end_session(&id, false, error).await;
        result
    }

    async fn claim(
        &self,
        request: Desktop,
    ) -> Result<(String, bool, tokio::sync::watch::Receiver<bool>)> {
        let mut state = self.live_calls.session.lock().await;
        let (s, video) = match request {
            Desktop::Start(chat, video) => {
                ensure!(state.as_ref().is_none_or(|s| s.view.ended()), "Busy");
                let s = self
                    .new_call(&chat, false, video, uuid::Uuid::new_v4().to_string())
                    .await?;
                self.archive.journal_live_call(&s.view).await?;
                (state.insert(s), video)
            }
            Desktop::Answer(id, video) => {
                let s = state
                    .as_mut()
                    .filter(|s| s.view.id == id && s.view.incoming && s.view.phase == "ringing")
                    .context("Not ringing")?;
                let video = video && s.view.video;
                let mut view = s.view.clone();
                view.phase = "preparing".into();
                self.archive.journal_live_call(&view).await?;
                s.view = view;
                (s, video)
            }
            _ => anyhow::bail!("Expected call request"),
        };
        self.changed();
        Ok((s.view.id.clone(), video, s.cancel.subscribe()))
    }

    async fn remote_handle(
        self: &Arc<Self>,
        id: &str,
        video: bool,
        source: queue::Receiver<Vec<i16>>,
    ) -> Result<CallHandle> {
        let client = self.connected().await?;
        let (offer, chat) = {
            let state = self.live_calls.session.lock().await;
            let s = state
                .as_ref()
                .filter(|s| s.view.id == id && !s.view.ended())
                .context("Call cancelled")?;
            (s.offer.clone(), s.view.chat.clone())
        };
        let voip = client.voip();
        let sink = queue::bounded::<Vec<i16>>(1).0;
        if let Some(offer) = offer {
            let mut b = voip.accept(&offer).audio_opus(source, sink);
            if video {
                let (tx, rx) = video_ports();
                b = b.video(tx, rx);
            }
            Ok(b.start().await?)
        } else {
            let jid = chat.parse()?;
            let mut b = voip.call(&jid).audio_opus(source, sink);
            if video {
                let (tx, rx) = video_ports();
                b = b.video(tx, rx);
            }
            Ok(b.start().await?)
        }
    }

    async fn remote_camera(&self, id: &str, enabled: bool, black: bool) -> Result<()> {
        let (handle, upgrade, resume) = {
            let state = self.live_calls.session.lock().await;
            let s = state
                .as_ref()
                .filter(|s| s.view.id == id && s.view.phase == "active")
                .context("Call inactive")?;
            (s.handle.clone(), s.upgrade.clone(), s.view.video)
        };
        if let Some(h) = handle {
            if enabled {
                let (tx, rx) = video_ports();
                if let Some(token) = upgrade {
                    h.accept_video(token, tx, rx).await?;
                } else if resume {
                    h.resume_video(tx, rx).await?;
                } else {
                    h.start_video(tx, rx).await?;
                }
            } else {
                h.stop_video().await?;
            }
        }
        let mut state = self.live_calls.session.lock().await;
        let s = state
            .as_mut()
            .filter(|s| s.view.id == id && !s.view.ended())
            .context("Call ended")?;
        s.view.camera = enabled;
        s.view.camera_fallback = enabled && black;
        if enabled {
            s.view.video = true;
            s.view.video_requested = false;
            s.upgrade = None;
        }
        self.changed();
        Ok(())
    }

    async fn run_owner(
        self: &Arc<Self>,
        id: &str,
        video: bool,
        black: bool,
        mut cancel: tokio::sync::watch::Receiver<bool>,
        input: &mut (impl AsyncBufRead + Unpin),
        output: &mut (impl AsyncWrite + Unpin),
    ) -> Result<()> {
        let source = queue::bounded(1).1;
        let (open, mut opening) = oneshot::channel();
        {
            let mut state = self.live_calls.session.lock().await;
            let s = state
                .as_mut()
                .filter(|s| s.view.id == id && s.view.phase == "preparing")
                .context("Call cancelled")?;
            s.view.phase = if self.config.demo {
                "active"
            } else {
                "calling"
            }
            .into();
            s.view.camera = video;
            s.view.camera_fallback = video && black;
            s.view.peer_camera = video;
            s.view.video = video;
            if self.config.demo {
                s.view.connected_at = Some(now());
            } else {
                *self
                    .live_calls
                    .backend
                    .route
                    .lock()
                    .unwrap_or_else(|e| e.into_inner()) = Some(Route {
                    source: source.clone(),
                    open,
                });
            }
            self.archive.journal_live_call(&s.view).await?;
        }
        self.changed();
        let start = self.remote_handle(id, video, source);
        tokio::pin!(start);
        let mut starting = !self.config.demo;
        let mut attached = None;
        let mut ready = None;
        let mut frame = Frame::default();
        let mut deadline = tokio::time::Instant::now() + Duration::from_secs(25);
        let setup_timeout = tokio::time::Instant::now() + Duration::from_secs(65);
        let mut connected = self.config.demo;
        loop {
            tokio::select! {
                biased;
                _=cancel.changed()=>return Ok(()),
                _=tokio::time::sleep_until(deadline)=>anyhow::bail!("Desktop disconnected"),
                _=tokio::time::sleep_until(setup_timeout),if !connected=>anyhow::bail!("Setup timeout"),
                result=&mut start,if starting=>{
                    starting=false;
                    let h=result?;
                    let mut state=self.live_calls.session.lock().await;
                    let Some(s)=state.as_mut().filter(|s|s.view.id==id && !s.view.ended()) else{drop(state);h.terminate().await;return Ok(())};
                    s.view.call_id=Some(h.call_id().into());
                    s.view.creator=Some(h.call_creator().to_string());
                    s.handle=Some(h.clone());
                    s.offer=None;
                    self.monitor_call(id,Some(h));
                    self.changed();
                },
                result=&mut opening,if attached.is_none() && !self.config.demo=>{
                    let Opening{spec,ctx,session,dialed}=result?;
                    let mut setup=Setup::from(spec);
                    setup.initial_opus=ctx.initial_codec.map(opus);
                    send(output,&Server::Open(Box::new(setup))).await?;
                    for (_,rotation) in &ctx.peer_video_orientations{send(output,&Server::Rotate(*rotation)).await?;}
                    ready=Some(dialed);
                    attached=Some(Attached{answer:session.take_rekey_receiver(),ctx,session});
                },
                msg=next_control(&mut attached),if attached.is_some()=>{
                    if let Some(msg)=msg?{
                        if matches!(msg,Server::StopCamera|Server::Disable(false)){
                            let mut state=self.live_calls.session.lock().await;
                            if let Some(s)=state.as_mut().filter(|s|s.view.id==id && s.view.camera){
                                s.view.camera=false;
                                s.view.camera_fallback=false;
                                self.changed();
                            }
                        }
                        send(output,&msg).await?;
                    }
                },
                msg=frame.recv(input)=>{
                    deadline=tokio::time::Instant::now()+Duration::from_secs(25);
                    match msg?{
                        Desktop::Ping=>send(output,&Server::Pong).await?,
                        Desktop::End=>return Ok(()),
                        Desktop::Mute(muted)=>tokio::time::timeout(Duration::from_secs(8),self.mute_call(id,muted)).await??,
                        Desktop::Camera(on,black)=>{
                            tokio::time::timeout(Duration::from_secs(10),self.remote_camera(id,on,black)).await??;
                            send(output,&Server::Camera(on)).await?;
                        }
                        Desktop::Dialed=>ready.take().context("Unexpected dial")?.send(()).map_err(|_|anyhow::anyhow!("Cancelled"))?,
                        Desktop::Connected if !connected && ready.is_none()=>{
                            let a=attached.as_mut().context("No media")?;
                            ensure!(a.ctx.on_media_connected.take().is_none_or(|hook|hook()),"Expired media");
                            a.session.publish(MediaEvent::MediaConnected);
                            connected=true;
                        }
                        _=>anyhow::bail!("Unexpected desktop control"),
                    }
                }
            }
        }
    }
}

struct Attached {
    answer: Option<queue::Receiver<control::PeerAnswer>>,
    ctx: MediaOpenContext,
    session: Arc<ResidentMediaSession>,
}
async fn next_control(plane: &mut Option<Attached>) -> Result<Option<Server>> {
    let a = plane.as_mut().context("No attached session")?;
    tokio::select! {
        result=async{a.answer.as_ref().unwrap().recv().await},if a.answer.is_some()=>{
            let answer=result?;
            a.answer=None;
            Ok(Some(Server::Answer(answer.answering_lid,answer.audio_codec.map(opus))))
        }
        result=a.ctx.video_channels.control.recv()=>Ok(match result?{
            VideoControl::Enable=>Some(Server::Enable(false)),
            VideoControl::EnableAwaitingAccept=>Some(Server::Enable(true)),
            VideoControl::Disable=>Some(Server::Disable(false)),
            VideoControl::DisableKeepLegacy=>Some(Server::Disable(true)),
            VideoControl::DisableOutbound=>Some(Server::StopCamera),
            VideoControl::RequireKeyframe=>Some(Server::Keyframe),
            VideoControl::RequestPeerKeyframe(u)=>Some(Server::RequestKeyframe(u==MediaKeyframeUrgency::Immediate)),
            VideoControl::SetOrientation(r)=>Some(Server::Rotate(r)),
            // Capture generations and cadence are local to the actual source.
            _=>None,
        })
    }
}

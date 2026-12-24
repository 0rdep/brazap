//! Run the native relay transport and media engine on the desktop without
//! constructing a WhatsApp Client, pairing a device or opening a database.
use super::*;
use transport::RelayTransportFactory;
use whatsapp_rust::{
    TokioRuntime,
    voip::{driver::RandTxIds, transport::RelayMediaChannelFactory},
    voip_control::wacore_backend::build_engine,
    wacore::voip::{CallChannels, engine::CodecDecisionSource, run_call},
};

fn codec(opus: bool) -> MediaAudioCodec {
    if opus {
        MediaAudioCodec::Opus
    } else {
        MediaAudioCodec::Mlow
    }
}

impl Setup {
    fn into_spec(self) -> MediaSessionSpec {
        MediaSessionSpec::builder()
            .key(
                MediaSessionKey::builder()
                    .call_id(self.call_id)
                    .generation(self.generation)
                    .build(),
            )
            .direction(if self.incoming {
                CallDirection::Incoming
            } else {
                CallDirection::Outgoing
            })
            .self_lid(self.self_lid)
            .peer_lid(self.peer_lid)
            .call_key(self.call_key)
            .ssrc(self.ssrc)
            .audio(
                MediaAudioSpec::builder()
                    .format(MediaAudioFormat::OPUS_16KHZ_60MS)
                    .io(MediaAudioIo::Pcm)
                    .build(),
            )
            .relay_token(self.relay_token)
            .auth_token(self.auth_token)
            .relay_ip(self.relay_ip)
            .relay_port(self.relay_port)
            .integrity_key(self.integrity_key)
            .warp_mi_tag_len(self.warp_mi_tag_len)
            .enable_media(self.enable_media)
            .enable_video(self.enable_video)
            .enable_sframe(self.enable_sframe)
            .build()
    }
}

pub(super) struct Engine {
    control: control::VideoControlSender,
    rekey: queue::Sender<control::PeerAnswer>,
    pub events: queue::Receiver<MediaEvent>,
    pub pictures: queue::Receiver<VideoFrame>,
    capture: queue::Sender<VideoInput>,
    generation: u64,
    feed: tokio::task::JoinSet<()>,
    pub driver: tokio::task::JoinSet<Result<()>>,
    pub dialed: queue::Receiver<()>,
}

impl Engine {
    pub fn start(s: Setup, audio: &media::Audio) -> Result<Self> {
        let initial = s.initial_opus.map(codec);
        let spec = s.into_spec();
        let endpoint = transport::RelayEndpointParams::from_spec(&spec).context("Invalid relay")?;
        // A remote server must not be able to direct the native dialer at
        // another service on the desktop's private network.
        let std::net::IpAddr::V4(ip) = endpoint.addr.ip() else {
            anyhow::bail!("Invalid relay")
        };
        let [a, b, ..] = ip.octets();
        ensure!(
            endpoint.addr.port() != 0
                && a != 0
                && a < 224
                && !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_documentation()
                && !(a == 100 && (64..128).contains(&b))
                && !(a == 198 && matches!(b, 18 | 19)),
            "Invalid relay"
        );
        let mut engine = build_engine(spec, Box::new(RandTxIds))?;
        if let Some(codec) = initial {
            engine.switch_audio_codec(codec, CodecDecisionSource::Negotiated)?;
        }
        let (control, video_ctl) = control::video_control_channel();
        let (rekey, answer) = queue::bounded(1);
        let (tx, events) = queue::bounded(64);
        let (video_out, pictures) = queue::bounded(video::QUEUE);
        let (capture, frames) = queue::bounded(2);
        let (ready, dialed) = queue::bounded(1);
        let channels = CallChannels {
            mic: audio.source(),
            speaker: audio.sink(),
            encoded_audio_in: queue::bounded(1).1,
            encoded_audio_out: queue::bounded(1).0,
            events: tx,
            rekey: Some(answer),
            video_in: queue::bounded(1).1,
            timed_video_in: Some(frames),
            video_out,
            video_ctl,
            group_ctl: None,
            media_stats: Default::default(),
        };
        let mut driver = tokio::task::JoinSet::new();
        driver.spawn(async move {
            let runtime = Arc::new(TokioRuntime);
            let factory = RelayMediaChannelFactory::new(endpoint.addr, runtime.clone());
            let (transport, rx) =
                tokio::time::timeout(Duration::from_secs(20), factory.connect()).await??;
            ready.send(()).await?;
            run_call(runtime, transport, rx, channels, engine).await;
            Ok(())
        });
        Ok(Self {
            control,
            rekey,
            events,
            pictures,
            capture,
            feed: Default::default(),
            generation: 0,
            driver,
            dialed,
        })
    }

    pub fn camera(&mut self, device: Option<&video::Video>) {
        self.feed.abort_all();
        self.generation += 1;
        let generation = self.generation;
        self.control
            .send(VideoControl::SetInputGeneration(generation));
        let Some(device) = device else { return };
        let source = device.source();
        self.control.send(VideoControl::SetTimestampStride(
            source.rtp_timestamp_stride(),
        ));
        device.keyframe();
        let Some(frames) = source.timed_frames() else {
            return;
        };
        let out = self.capture.clone();
        self.feed.spawn(async move {
            while let Ok(f) = frames.recv().await {
                let input = VideoInput::builder()
                    .generation(generation)
                    .data(f.data)
                    .timestamp(f.timestamp)
                    .maybe_captured_at(f.captured_at)
                    .build();
                if out.send(input).await.is_err() {
                    break;
                }
            }
        });
    }
    pub fn request_frame(&self) {
        self.control.send(VideoControl::RequestPeerKeyframe(
            MediaKeyframeUrgency::Immediate,
        ));
    }
    pub fn command(&self, msg: Server) -> Result<()> {
        let command = match msg {
            Server::Answer(lid, format) => {
                self.rekey
                    .try_send(
                        control::PeerAnswer::builder()
                            .answering_lid(lid)
                            .maybe_audio_codec(format.map(codec))
                            .build(),
                    )
                    .map_err(|_| anyhow::anyhow!("Invalid call answer"))?;
                return Ok(());
            }
            Server::Enable(true) => VideoControl::EnableAwaitingAccept,
            Server::Enable(false) => VideoControl::Enable,
            Server::Disable(true) => VideoControl::DisableKeepLegacy,
            Server::Disable(false) => VideoControl::Disable,
            Server::StopCamera => VideoControl::DisableOutbound,
            Server::Rotate(r) => VideoControl::SetOrientation(r),
            Server::Keyframe => VideoControl::RequireKeyframe,
            Server::RequestKeyframe(urgent) => VideoControl::RequestPeerKeyframe(if urgent {
                MediaKeyframeUrgency::Immediate
            } else {
                MediaKeyframeUrgency::Coalesced
            }),
            _ => anyhow::bail!("Unexpected call command"),
        };
        ensure!(self.control.send(command), "Video plane closed");
        Ok(())
    }
}

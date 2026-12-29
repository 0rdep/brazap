#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

use anyhow::{Context, Result};

#[cfg(any(debug_assertions, feature = "memory-profiling"))]
#[global_allocator]
static ALLOCATOR: procwatch::alloc::Counting = procwatch::alloc::Counting::system();

fn main() {
    // Rune reports UI commits slower than this on stderr, which Windows
    // builds forward to brazap.log (`logging::capture_stderr`): what a slow
    // machine spent its time on (view, layout, text) and what caused it.
    if std::env::var_os("RUNE_COMMIT_BUDGET_MS").is_none() {
        // SAFETY: still before any other thread exists.
        unsafe { std::env::set_var("RUNE_COMMIT_BUDGET_MS", "50") };
    }
    procwatch::alloc::tag_thread("main/UI");
    if let Err(error) = run() {
        eprintln!("Brazap: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(target_os = "linux")]
    if args.first().is_some_and(|arg| arg == "--install-service") {
        use std::os::unix::process::CommandExt;
        let error = std::process::Command::new("python3")
            .args(["-I", "-c", include_str!("../scripts/mcp-access"), "install"])
            .arg(std::env::current_exe()?)
            .arg(include_str!("../packaging/linux/brazap-server.service"))
            .args(&args[1..])
            .exec();
        return Err(error).context("The Linux service installer requires Python 3");
    }
    if args.iter().any(|arg| arg == "--version" || arg == "-V") {
        println!("Brazap {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        #[cfg(target_os = "linux")]
        println!(
            "  --install-service          Set up a systemd user service (--help for automation)"
        );
        println!("  --local                    Open the local desktop, ignoring the saved server");
        println!(
            "  --server --sync-port PORT   Listen for a TLS proxy on loopback\n  --connect wss://HOST        Use a paired server\n  --pair                      Read a one-time invitation from stdin\n  --invite                    Generate a five-minute invitation\n  --device-code               Show this client's approval code\n  --approve CODE              Trust another device\n  --devices / --revoke CODE   List / disconnect trusted devices"
        );
        println!(
            "Remote operation:\n  brazap --server            Own a persistent WhatsApp profile on the server\n  brazap --connect SSH_HOST  Open the desktop over authenticated OpenSSH\n  brazap --bridge            Serve one SSH stdio channel for --connect\n"
        );
        println!(
            "Brazap — native WhatsApp client\n\nUsage:\n  brazap             Open the desktop app\n  brazap --headless  Run the shared WhatsApp service without a window\n  brazap --diagnostics  Report memory/cache diagnostics from the running app\n\n  brazap --demo      Explore fictional data without a WhatsApp account\n  brazap --version   Print the installed version\n\nSet BRAZAP_DATA_DIR to select a different SQLite data directory.\nMCP over HTTP is off by default. Enable it in Settings → MCP or set BRAZAP_MCP=1\n(BRAZAP_MCP=0 forces it off). Connect your client to http://127.0.0.1:3789/mcp."
        );
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--mcp") {
        anyhow::bail!(
            "The stdio bridge was removed. Enable MCP in Brazap and configure your client with the HTTP URL from Settings → MCP."
        );
    }
    let server = args.iter().any(|a| a == "--server");
    let sync_port = args
        .iter()
        .position(|a| a == "--sync-port")
        .map(|i| {
            anyhow::ensure!(server, "--sync-port requires --server");
            Ok::<_, anyhow::Error>(
                args.get(i + 1)
                    .context("Missing sync port")?
                    .parse::<std::num::NonZeroU16>()?
                    .get(),
            )
        })
        .transpose()?;
    anyhow::ensure!(
        !args.iter().any(|a| a.starts_with("--connect=")),
        "Use --connect HOST"
    );
    let bridge = args.iter().any(|a| a == "--bridge");
    let connect = args.iter().position(|a| a == "--connect");
    let local = args.iter().any(|a| a == "--local");
    let headless = args.iter().any(|a| a == "--headless");
    anyhow::ensure!(
        [
            server,
            bridge,
            connect.is_some(),
            local,
            headless,
            args.iter().any(|a| a == "--headless-memory")
        ]
        .into_iter()
        .filter(|v| *v)
        .count()
            <= 1,
        "Choose just one Brazap operating mode"
    );
    let mut config = brazap::config::Config::load()?;
    config.server = server;
    if server && let Some(origin) = std::env::var_os("BRAZAP_MCP_ORIGIN") {
        let origin = origin
            .to_str()
            .context("Invalid MCP origin")?
            .trim_end_matches('/');
        let host = origin
            .strip_prefix("https://")
            .context("BRAZAP_MCP_ORIGIN requires https://HOST")?;
        anyhow::ensure!(
            !host.contains('@') && host.parse::<axum::http::uri::Authority>().is_ok(),
            "Use https://HOST[:PORT] without a path"
        );
        config.mcp_origin = Some(origin.to_ascii_lowercase());
    }
    if let Some(index) = connect {
        let host = args
            .get(index + 1)
            .context("--connect needs an SSH host alias")?;
        if host.starts_with("wss://") || host.starts_with("https://") {
            config.connect = Some(brazap::config::Config::wss_address(host)?);
        } else {
            anyhow::ensure!(
                !host.is_empty()
                    && !host.starts_with('-')
                    && host
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"._-@:".contains(&b)),
                "Use wss://HOST or an SSH alias"
            );
            config.connect = Some(host.clone());
        }
    }
    if let Some(index) = args.iter().position(|arg| arg == "--data-dir") {
        config.data_dir = args
            .get(index + 1)
            .context("--data-dir needs a path")?
            .into();
        std::fs::create_dir_all(&config.data_dir)?;
    }
    config.demo =
        args.iter().any(|a| a == "--demo") || config.data_dir.join(".brazap-demo").exists();
    config.desktop_route = config.data_dir.join(if config.demo {
        "desktop-mode-demo.json"
    } else {
        "desktop-mode.json"
    });
    let actions: Vec<_> = args
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            matches!(
                a.as_str(),
                "--invite" | "--pair" | "--device-code" | "--approve" | "--devices" | "--revoke"
            )
        })
        .collect();
    // Only a normal desktop launch follows the UI preference. A daemon,
    // bridge, local diagnostics or invitation command must never be redirected.
    if cfg!(feature = "desktop")
        && !local
        && connect.is_none()
        && !server
        && !bridge
        && !headless
        && actions.is_empty()
        && !args.iter().any(|a| {
            matches!(
                a.as_str(),
                "--diagnostics" | "--headless-memory" | "--notification-preview"
            )
        })
    {
        config.connect = config
            .saved_server()
            .context("Could not load desktop mode; use --local to open the local profile")?;
    }
    if let Some(host) = &config.connect {
        config.data_dir = config
            .data_dir
            .join("clients")
            .join(blake3::hash(host.as_bytes()).to_hex().as_str());
    }
    if config.demo
        && (config.connect.is_some()
            || (!args.iter().any(|a| a == "--data-dir") && args.iter().any(|a| a == "--demo")))
    {
        config.data_dir = config.data_dir.join("demo");
    }
    std::fs::create_dir_all(&config.data_dir)?;
    if let Some(&(index, action)) = actions.first() {
        anyhow::ensure!(
            actions.len() == 1 && !server && !bridge && !headless,
            "Choose one device management command"
        );
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(brazap::ipc::devices::command(
                &config,
                &action[2..],
                args.get(index + 1).map(String::as_str),
            ));
    }
    if bridge {
        return tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?
            .block_on(brazap::ipc::serve_stdio(&config));
    }
    brazap::logging::initialize(&config)?;
    if args.iter().any(|arg| arg == "--diagnostics") {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let value = runtime.block_on(
            brazap::ipc::Remote::load(&config)?
                .request("brazap/diagnostics", serde_json::json!({})),
        )?;
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    if args.iter().any(|arg| arg == "--headless-memory") {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        return runtime.block_on(async {
            let instance = brazap::ipc::start_or_connect(config).await?;
            let service = instance
                .owned
                .context("Close the running Brazap instance before measuring the backend alone")?;
            tokio::time::sleep(std::time::Duration::from_secs(5)).await;
            let report = service.diagnostics().await;
            service.shutdown().await;
            println!("{}", serde_json::to_string_pretty(&report?)?);
            Ok(())
        });
    }
    if headless || server {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()?;
        return runtime.block_on(async {
            #[cfg(target_os = "linux")]
            let profile = config.clone();
            let instance = brazap::ipc::start_or_connect(config).await?;
            #[cfg(target_os = "linux")]
            if instance.owned.is_some() {
                profile.use_disk_temp("service");
            }
            if let Some(port)=sync_port{
                brazap::ipc::listen(instance.owned.clone().context("Missing server")?,instance.remote.clone(),port).await?;
                eprintln!("Brazap sync proxy target: 127.0.0.1:{port}/v1/sync");
            }
            let mcp = instance
                .remote
                .request("brazap/mcp/status", serde_json::json!({}))
                .await?;
            if mcp["enabled"].as_bool() == Some(true) {
                eprintln!("MCP enabled. Connect at {} and approve new clients in the Brazap window.", mcp["address"].as_str().unwrap_or("Settings → MCP"));
            } else {
                eprintln!(
                    "Brazap service ready. The MCP server is off; restart with BRAZAP_MCP=1 or turn it on in Settings → MCP to connect an MCP client."
                );
            }
            if let Some(service) = instance.owned {
                tokio::select! {
                    result = shutdown_signal() => result?,
                    _ = service.wait_for_server_update() => {}
                }
                service.shutdown().await;
            } else {
                shutdown_signal().await?;
            }
            Ok(())
        });
    }
    #[cfg(feature = "desktop")]
    {
        let initial_chat = args
            .iter()
            .position(|arg| arg == "--open-chat")
            .map(|index| {
                brazap::notifications::activation_target(
                    args.get(index + 1)
                        .context("--open-chat needs a chat link")?,
                )
            })
            .transpose()?;
        #[cfg(target_os = "windows")]
        if let Some(index) = args.iter().position(|arg| arg == "--notification-preview") {
            let chat = brazap::notifications::chat_from_link(
                args.get(index + 1)
                    .context("--notification-preview needs a chat address")?,
            )?;
            return brazap::windows_integration::preview(&config, &chat);
        }
        let desktop_lease = brazap::ipc::desktop_lease(&config)?;
        #[cfg(target_os = "windows")]
        let desktop_lease = if desktop_lease.is_none()
            && let [arg] = args.as_slice()
            && let Some(language) = arg.strip_prefix("--after-install=")
        {
            let Some(lease) = brazap::ipc::replace_desktop(&config, language)? else {
                return Ok(());
            };
            Some(lease)
        } else {
            desktop_lease
        };
        if desktop_lease.is_none() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let _activated = runtime.block_on(brazap::ipc::activate_existing(
                &config,
                initial_chat.as_deref(),
            ))?;
            #[cfg(target_os = "windows")]
            if let Some(pid) = _activated["pid"].as_u64() {
                brazap::windows_integration::allow_activation(pid as u32);
            }
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        config.use_disk_temp("desktop");
        if let Some(_service_lease) = brazap::ipc::idle_service_lease(&config)? {
            match brazap::updates::install_pending(&config) {
                Ok(true) => return Ok(()),
                Ok(false) => {}
                Err(error) => {
                    log::warn!("Could not apply the downloaded update on launch: {error:#}")
                }
            }
        }
        // Wayland matches windows to packaging/linux/brazap.desktop by this ID.
        #[cfg(target_os = "linux")]
        {
            rune::set_app_id("brazap");
            if !config.demo {
                brazap::linux_integration::install_launcher();
            }
        }
        #[cfg(target_os = "windows")]
        brazap::logging::capture_stderr();
        brazap::ui::run(config, initial_chat)
    }
    #[cfg(not(feature = "desktop"))]
    {
        anyhow::bail!(
            "This build has no desktop UI. Use --headless or rebuild with default features."
        )
    }
}

async fn shutdown_signal() -> Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        tokio::select! {
            _ = terminate.recv() => {},
            result = tokio::signal::ctrl_c() => result?,
        }
    }
    #[cfg(not(unix))]
    tokio::signal::ctrl_c().await?;
    Ok(())
}

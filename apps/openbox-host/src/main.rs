#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod generic_broker;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod official_acp;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod official_auth;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[path = "acp_process.rs"]
mod offline_acp_process;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod prompt_parts;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod question;
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
mod session_config;
mod tool_lab;
mod transport;

fn network_guard_probe(port: u16) -> bool {
    use std::net::{Ipv4Addr, SocketAddrV4, TcpStream};
    use std::time::Duration;
    let local = SocketAddrV4::new(Ipv4Addr::LOCALHOST, port).into();
    let external = SocketAddrV4::new(Ipv4Addr::new(192, 0, 2, 1), 9).into();
    TcpStream::connect_timeout(&local, Duration::from_secs(1)).is_ok()
        && TcpStream::connect_timeout(&external, Duration::from_secs(1))
            .is_err_and(|e| e.raw_os_error() == Some(libc::EPERM))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> std::io::Result<()> {
    let args: Vec<_> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--offline-capabilities") {
        if args.len() != 2 {
            std::process::exit(1);
        }
        println!(
            "{{\"schema\":\"openbox.offline.capabilities.v1\",\"pupu_tools_multiturn\":{},\"pupu_tools_cancel\":{},\"pupu_tools_cold_resume\":{}}}",
            cfg!(all(target_os = "macos", target_arch = "aarch64")),
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                1
            } else {
                0
            },
            if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
                1
            } else {
                0
            }
        );
        return Ok(());
    }
    if args.get(1).is_some_and(|a| a == "--offline-network-guard") {
        let valid = args.len() == 3
            && args[2]
                .parse::<u16>()
                .is_ok_and(|p| p != 0 && network_guard_probe(p));
        std::process::exit(if valid { 0 } else { 1 });
    }
    #[cfg(unix)]
    if args.get(1).is_some_and(|a| a == "--goose-dev-pin-env") {
        return openbox_host::goose_dev::probe::pin_env(&args[2..]).await;
    }
    #[cfg(unix)]
    if args.get(1).is_some_and(|a| a == "--dev-goose") {
        return openbox_host::goose_dev::devapi::run(&args[2..]).await;
    }
    // The S1 tools probe mounts a test control surface: debug builds only.
    #[cfg(all(unix, debug_assertions))]
    if args.get(1).is_some_and(|a| a == "--goose-dev-tools-probe") {
        return openbox_host::goose_dev::probe::tools_probe(&args[2..]).await;
    }
    #[cfg(not(debug_assertions))]
    if args.get(1).is_some_and(|a| a == "--goose-dev-tools-probe") {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "--goose-dev-tools-probe is a test mode of debug builds only",
        ));
    }
    if args.get(1).is_some_and(|a| a == "--offline-pupu-tool") {
        return tool_lab::run(&args).await;
    }
    if args.get(1).is_some_and(|a| a == "--official-acp") {
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        return official_acp::run(&args).await;
        #[cfg(not(all(target_os = "macos", target_arch = "aarch64")))]
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "official ACP requires macOS arm64",
        ));
    }
    transport::run().await
}

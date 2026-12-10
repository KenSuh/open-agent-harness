fn main() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let peer_source = "src/bridge/broker/macos_peer.c";
        println!("cargo:rerun-if-changed={peer_source}");
        cc::Build::new()
            .file(peer_source)
            .warnings_into_errors(true)
            .compile("oah_macos_bridge_peer");
    }
}

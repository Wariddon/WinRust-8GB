fn main() {
    println!("cargo:rerun-if-changed=app.rc");
    println!("cargo:rerun-if-changed=app.ico");
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();
    // wlanapi.dll only on first use: Windows Server without the Wireless LAN Service has none, and a missing import
    // stopped the exe before main (#390). Every Wlan* call asks winrust_common::wlan_api() first.
    // MinGW links wlanapi directly and cannot use MSVC delay-load arguments.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg=/DELAYLOAD:wlanapi.dll");
        println!("cargo:rustc-link-arg=delayimp.lib");
    }
}

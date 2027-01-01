fn main() {
    let windows = std::env::var_os("CARGO_CFG_WINDOWS").is_some();
    let ui = if windows {
        "ui/windows.slint"
    } else {
        "ui/main.slint"
    };
    slint_build::compile(ui).expect("Slint UI compiles");
}

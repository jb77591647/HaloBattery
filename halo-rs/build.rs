fn main() {
    // The Fluent design system ships with Windows 11 styling; picking it here
    // makes every standard widget (Button, AboutSlint, ...) render natively.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint build failed");

    // Embed the application icon so Explorer / taskbar show it on the exe.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/app.ico");
        res.compile().expect("embed app.ico");
    }
}

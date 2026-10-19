fn main() {
    // The Fluent design system ships with Slint; picking it here makes every
    // standard widget (Button, AboutSlint, ...) render the Windows 11 way.
    let config = slint_build::CompilerConfiguration::new().with_style("fluent".into());
    slint_build::compile_with_config("ui/app.slint", config).expect("Slint build failed");
}

fn main() {
    // Icon resource ID 1: gpui loads it as the window/taskbar icon, Explorer shows it for the exe.
    embed_resource::compile("assets/doca.rc", embed_resource::NONE).manifest_optional().unwrap();
}

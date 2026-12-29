fn main() {
    if std::path::Path::new("assets/icon.ico").exists() {
        let _ = winresource::WindowsResource::new().set_icon("assets/icon.ico").compile();
    }
}

fn main() {
    if cfg!(target_os = "windows") {
        let mut res = winres::WindowsResource::new();
        res.set_icon("icon.ico");
        res.set("ProductName", "Primary Monitor Switcher");
        res.set("FileDescription", "Переключение основного монитора");
        res.set("FileVersion", "0.1.0.0");
        res.set("ProductVersion", "0.1.0.0");
        res.compile().expect("не удалось скомпилировать ресурсы");
    }
}
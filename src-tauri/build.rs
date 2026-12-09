fn main() {
    // 图标或配置变化时强制重新生成 Windows 资源（RT_GROUP_ICON / 清单），
    // 否则 exe、托盘与桌面快捷方式会一直沿用第一次构建时的旧图标。
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=icons/icon.png");
    println!("cargo:rerun-if-changed=icons/32x32.png");
    println!("cargo:rerun-if-changed=icons/128x128.png");
    println!("cargo:rerun-if-changed=icons/256x256.png");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    tauri_build::build()
}

// 等价原版 DllMain.cpp 中的 #pragma comment(linker, "/export:...")
// 将 dinput8 的 6 个导出函数转发到系统 dinput8.dll
fn main() {
    let forwards: [(&str, bool); 6] = [
        ("DirectInput8Create", false),
        ("DllCanUnloadNow", true),
        ("DllGetClassObject", true),
        ("DllRegisterServer", true),
        ("DllUnregisterServer", true),
        ("GetdfDIJoystick", false),
    ];

    for (name, is_private) in forwards {
        let target = format!(r"C:\Windows\System32\dinput8.dll.{}", name);
        if is_private {
            println!("cargo:rustc-link-arg=/EXPORT:{}={},PRIVATE", name, target);
        } else {
            println!("cargo:rustc-link-arg=/EXPORT:{}={}", name, target);
        }
    }
}

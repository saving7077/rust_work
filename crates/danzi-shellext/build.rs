//! 메뉴 아이콘(리소스 ID 101)을 DLL 에 삽입한다. GetIcon 이 "<dll>,-101" 로 참조한다.
fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=menu.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        embed_resource::compile_for_everything("icon.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}
//! Windows 실행파일(.exe) 아이콘으로 gemini.ico 를 넣는다 (탐색기/작업표시줄/바로가기에 표시).

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=gemini.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        embed_resource::compile("icon.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}

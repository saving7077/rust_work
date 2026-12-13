//! Windows 실행 파일 아이콘 삽입 + unrar(C++) 정적 라이브러리가 쓰는 시스템 라이브러리 링크.

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=danzi.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        // unrar의 system.cpp가 OpenProcessToken(advapi32) 등을 참조한다
        println!("cargo:rustc-link-lib=advapi32");
        embed_resource::compile("icon.rc", embed_resource::NONE).manifest_optional().unwrap();
    }
}

//! Windows ?ㅽ뻾?뚯씪(.exe) ?꾩씠肄섏쑝濡?webp_conv.ico 瑜??ｋ뒗??(?먯깋湲??묒뾽?쒖떆以?諛붾줈媛湲곗뿉 ?쒖떆).

fn main() {
    println!("cargo:rerun-if-changed=icon.rc");
    println!("cargo:rerun-if-changed=webp_conv.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        embed_resource::compile("icon.rc", embed_resource::NONE)
            .manifest_optional()
            .unwrap();
    }
}

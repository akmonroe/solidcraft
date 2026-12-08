//! Stamps the commit and build date the app reports (`build_stamp`, shared with the CLI and the
//! web app), and on Android routes the library's pthread key calls to src/tls_keys.rs.

#[path = "../solidcraft-cli/build_stamp.rs"]
mod build_stamp;

/// The functions src/tls_keys.rs stands in for (`__wrap_*`; the C library's are `__real_*`).
const WRAPPED: [&str; 4] = ["pthread_key_create", "pthread_key_delete", "pthread_getspecific", "pthread_setspecific"];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=../solidcraft-cli/build_stamp.rs");
    build_stamp::stamp();
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "android") {
        for function in WRAPPED {
            println!("cargo:rustc-cdylib-link-arg=-Wl,--wrap={function}");
        }
    }
}

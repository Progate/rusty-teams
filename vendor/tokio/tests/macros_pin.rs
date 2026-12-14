#![cfg(feature = "macros")]

#[cfg(all(all(target_family = "wasm", not(target_vendor = "browseros")), not(target_os = "wasi")))]
use wasm_bindgen_test::wasm_bindgen_test as maybe_tokio_test;

#[cfg(not(all(all(target_family = "wasm", not(target_vendor = "browseros")), not(target_os = "wasi"))))]
use tokio::test as maybe_tokio_test;

async fn one() {}
async fn two() {}

#[maybe_tokio_test]
async fn multi_pin() {
    tokio::pin! {
        let f1 = one();
        let f2 = two();
    }

    (&mut f1).await;
    (&mut f2).await;
}

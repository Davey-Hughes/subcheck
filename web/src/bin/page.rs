fn main() {
    #[cfg(target_family = "wasm")]
    subcheck_web::page::start();
}

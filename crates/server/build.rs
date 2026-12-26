fn main() {
    println!("cargo:rerun-if-changed=../../ui/dist");
    let index = std::path::Path::new("../../ui/dist/index.html");
    if !index.exists() {
        panic!("ui/dist/index.html is missing; run `npm ci && npm run build` in ui/");
    }
}

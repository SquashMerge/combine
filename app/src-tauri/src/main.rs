fn main() {
    #[cfg(all(target_os = "linux", feature = "linux-pages"))]
    combine_app::pages::linux::sandbox::try_if_asked();
    combine_app::run()
}

fn main() {
    #[cfg(target_os = "linux")]
    combine_app::pages::linux::sandbox::try_if_asked();
    combine_app::run()
}

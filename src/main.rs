#![windows_subsystem = "windows"]
fn main() {
    if plumevr::desktop::run().is_err() {
        plumevr::desktop::failed();
    }
}

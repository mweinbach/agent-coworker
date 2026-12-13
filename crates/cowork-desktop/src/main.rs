//! Binary entrypoint for the native Cowork desktop client.

fn main() {
    // The update supervisor (`--apply-update`) and the `--version` probe never start the app.
    if cowork_desktop::handle_update_entrypoints() {
        return;
    }
    cowork_desktop::run();
}

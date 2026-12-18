const COMMANDS: &[&str] = &["set_app_pin", "clear_app_pin", "app_pin_status", "take_shared_text"];

fn main() {
  tauri_plugin::Builder::new(COMMANDS)
    .android_path("android")
    .ios_path("ios")
    .build();
}

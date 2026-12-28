fn main() {
    ride_license_build::emit_for_build_script(
        &["ride-std-chat"],
        ride_license_build::FrontendDeps::StdUiEntry("crates/ride-std/ui/src/chat/main.tsx"),
    );
}

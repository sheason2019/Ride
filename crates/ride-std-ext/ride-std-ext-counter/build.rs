fn main() {
    ride_license_build::emit_for_build_script(
        &["ride-std-ext-counter"],
        ride_license_build::FrontendDeps::StdUiEntry("crates/ride-std/ui/src/counter/main.tsx"),
    );
}

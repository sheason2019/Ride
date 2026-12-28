fn main() {
    ride_license_build::emit_for_build_script(
        &["ride-std-agent"],
        ride_license_build::FrontendDeps::None,
    );
}

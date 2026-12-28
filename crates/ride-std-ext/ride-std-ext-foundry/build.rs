fn main() {
    ride_license_build::emit_for_build_script(
        &["ride-std-ext-foundry", "ride-js-runtime"],
        ride_license_build::FrontendDeps::None,
    );
}

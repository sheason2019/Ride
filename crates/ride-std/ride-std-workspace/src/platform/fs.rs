//! Where a bundle's guest paths land on the host that runs it. The mapping
//! itself lives in `ride-std-core`, shared with the machine module; these
//! re-exports keep every path this crate spells.

pub use ride_std_core::fsmap::{
    BUNDLE_ROOT, HOST_ROOT, bundle_host_path, host_fs_path, map_bundle_path, set_bundle_host_dir,
    unmap_host_path,
};

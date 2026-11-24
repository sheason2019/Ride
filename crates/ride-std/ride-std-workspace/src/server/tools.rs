//! Composition of the tools an agent of a workspace is offered. All of them
//! now come from optional bundles on the tool-catalog onion.

use crate::workspace::Ride;
use crate::workspace::tools::{Caller, Offered};
use std::sync::{Arc, Weak};

pub(crate) fn offered(_ride: Weak<Ride>) -> Offered {
    Arc::new(move |_caller: Caller, _updates| Vec::new())
}

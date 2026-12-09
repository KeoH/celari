use std::fmt;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

macro_rules! define_id {
    ($name:ident, $doc:expr) => {
        #[doc = $doc]
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(transparent)]
        pub struct $name(pub Uuid);

        impl $name {
            /// Generates a new random v4 identifier.
            pub fn new() -> Self {
                Self(Uuid::new_v4())
            }

            /// Wraps an existing [`Uuid`].
            pub const fn from_uuid(uuid: Uuid) -> Self {
                Self(uuid)
            }

            /// Returns the underlying [`Uuid`].
            pub const fn as_uuid(self) -> Uuid {
                self.0
            }
        }

        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                fmt::Display::fmt(&self.0, f)
            }
        }

        impl From<Uuid> for $name {
            fn from(value: Uuid) -> Self {
                Self(value)
            }
        }

        impl From<$name> for Uuid {
            fn from(value: $name) -> Self {
                value.0
            }
        }
    };
}

define_id!(SceneId, "Unique identifier for a [`Scene`](crate::project::Scene).");
define_id!(LayerId, "Unique identifier for a [`Layer`](crate::timeline::Layer).");
define_id!(SymbolId, "Unique identifier for a [`Symbol`](crate::elements::Symbol).");
define_id!(AudioAssetId, "Unique identifier for an audio asset in the project library.");
define_id!(BitmapAssetId, "Unique identifier for a bitmap asset in the project library.");
define_id!(ElementId, "Unique identifier for a display element or vector shape.");
define_id!(ClipId, "Unique identifier for an audio clip placement on a timeline.");
define_id!(ColorSwatchId, "Unique identifier for a linked color swatch in the library.");
define_id!(FolderId, "Unique identifier for a library folder.");
define_id!(ExternalLibraryId, "Unique identifier for a linked external/master library file.");

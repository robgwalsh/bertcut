/// An enum whose variants have names that are written to disk and printed on keycaps.
///
/// The name is the variant's own spelling, which is what a stored key customization holds
/// and what a slot id is built from — so renaming a variant is a change to a file format.
macro_rules! named_enum {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident {
            $( $(#[$variant_meta:meta])* $variant:ident ),* $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        $vis enum $name {
            $( $(#[$variant_meta])* $variant ),*
        }

        impl $name {
            /// Every variant, in declaration order.
            pub const ALL: &'static [$name] = &[ $( $name::$variant ),* ];

            /// The variant's name, as declared.
            pub const fn name(self) -> &'static str {
                match self {
                    $( $name::$variant => stringify!($variant) ),*
                }
            }

            /// The variant with exactly that name.
            pub fn parse(text: &str) -> Option<$name> {
                match text {
                    $( stringify!($variant) => Some($name::$variant), )*
                    _ => None,
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.name())
            }
        }
    };
}

pub mod gesture_text;
mod key_bindings;
pub mod key_map;

pub use key_bindings::{BindingSlot, ControlEntry, KeyBindings, RebindResult};
pub use key_map::{EditorIntent, EditorKey, EditorMode, EditorModifiers, KeyBinding};

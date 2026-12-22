//! Search providers, persistence and provider adapters.

pub mod applications;
pub mod clipboard;
pub mod clipboard_image;
pub mod files;
pub mod nucleo_index;
pub mod root_search;
pub mod storage;

use eskaisrun_core::ProviderKind;

/// Returns the provider kinds planned for the initial product surface.
#[must_use]
pub const fn planned_provider_kinds() -> [ProviderKind; 4] {
    [ProviderKind::Application, ProviderKind::Clipboard, ProviderKind::Secret, ProviderKind::File]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn planned_provider_order_matches_initial_product_surface() {
        let expected = [
            ProviderKind::Application,
            ProviderKind::Clipboard,
            ProviderKind::Secret,
            ProviderKind::File,
        ];

        assert_eq!(planned_provider_kinds(), expected);
    }
}

# Windows drop handling

Source: [rf-gpui, gpui_platform_windows at 8f54b76a](https://github.com/gelenmedya/rf-gpui/tree/8f54b76a704621ddb7b2e782242158243a235a3b/crates/gpui_platform_windows) (Apache-2.0).

The manifest expands the original workspace dependencies. Patch both Cargo sources so the application and GPUI share one drop handler.
The fork changes only src/dnd_hint.rs and src/window.rs. A right-button drop can delegate to the Shell with the source IDataObject and allowed effects after GPUI identifies the target. Cancellation must return DROPEFFECT_NONE before the source resumes. See rf-app's shell_right_drop and rf-win's sendto::right_drop.

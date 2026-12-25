# Windows drop handling

Source: [rf-gpui, gpui_platform_windows at 53f1ec86](https://github.com/gelenmedya/rf-gpui/tree/53f1ec86814bedabd8a926401a0db8a3b95e85cd/crates/gpui_platform_windows) (Apache-2.0).

The manifest expands the original workspace dependencies. Patch both Cargo sources so the application and GPUI share one drop handler.
The fork changes only src/dnd_hint.rs and src/window.rs. A right-button drop can delegate to the Shell with the source IDataObject and allowed effects after GPUI identifies the target. Cancellation must return DROPEFFECT_NONE before the source resumes. See rf-app's shell_right_drop and rf-win's sendto::right_drop.

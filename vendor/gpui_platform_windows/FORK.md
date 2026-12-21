# Windows drop handling

Source: [rf-gpui, gpui_platform_windows at 0d625617](https://github.com/gelenmedya/rf-gpui/tree/0d625617789fe3267ed3436fb32d1e4d3c976703/crates/gpui_platform_windows) (Apache-2.0).

The manifest expands the original workspace dependencies. Patch both Cargo sources so the application and GPUI share one drop handler.
The fork changes only src/dnd_hint.rs and src/window.rs. A right-button drop can delegate to the Shell with the source IDataObject and allowed effects after GPUI identifies the target. Cancellation must return DROPEFFECT_NONE before the source resumes. See rf-app's shell_right_drop and rf-win's sendto::right_drop.

# What this fork changes

This is [zed-industries/gpui](https://github.com/zed-industries/gpui) at the tag `v0.3.0`, with changes by
[4rtofl](https://github.com/4rtofl) on the branch `v0.3.0-rtl` for
[Gasho](https://github.com/4rtofl/Gasho.GPUI). It is distributed under the same license, Apache-2.0
([LICENSE-APACHE](LICENSE-APACHE)). It is not made or supported by Zed Industries.

It adds right-to-left layout, for Arabic and Hebrew:

- A window whose `LayoutDirection` is `RightToLeft` is laid out from right to left. `crates/gpui/src/mirror.rs` says how.
  A window that starts at the left, as every window does unless it is told otherwise, is drawn as before.
- Text that mixes right-to-left and left-to-right words has its backgrounds, underlines, colors, selections and carets
  on the right characters.

It takes these from pull requests to zed-industries/gpui, whose authors are those of the commits here:

| Pull request | By | Commit here |
| --- | --- | --- |
| [#429](https://github.com/zed-industries/gpui/pull/429) Lay out right-to-left paragraphs on Windows | JameelSawafta | `379d06e2` |
| [#484](https://github.com/zed-industries/gpui/pull/484) Glyphs of right-to-left lines in visual order (wgpu) | MSedgeMC | `26fe73a7` |
| [#363](https://github.com/zed-industries/gpui/pull/363) Right-to-left words whose runs differ (wgpu) | Fardad Mohammadi | `1b6d2076` |
| [#453](https://github.com/zed-industries/gpui/pull/453) Wrap right-to-left paragraphs in reading order | Hossein Mohammadi | `efff2cab` |
| [#433](https://github.com/zed-industries/gpui/pull/433) Carets and selections in right-to-left text | JameelSawafta | reworked in `crates/gpui/src/text_system/line_layout.rs` |

It also has what is on the branch `v0.3.0-touch-ime`, touchscreens on Wayland and Windows, and the candidates of an IME on
Windows:

| Change | By | Commit here |
| --- | --- | --- |
| [#446](https://github.com/zed-industries/gpui/pull/446) Touchscreens on Wayland | W4HO | `57b23e95` |
| [#814](https://github.com/zed-industries/gpui/pull/814) Window controls at the point Windows asks about | Yuichiro Oishi | `322fdeed` |
| Touchscreens on Windows (`WM_POINTER*`) | Yuichiro Oishi | `fca01dc1` |
| Touches on Windows told in order, and not while another is handled | Yuichiro Oishi | `f8fd6961` |
| Where a scroll by fingers on Wayland starts and ends | Yuichiro Oishi | `d961efef`, `6bab5dd1` |
| [#165](https://github.com/zed-industries/gpui/pull/165) The candidates of a Windows IME off the line being typed | Yuichiro Oishi | `48455571`, `0bb3b3a2` |

In a right-to-left window, that point is flipped as every other one is.

## Files that differ from `v0.3.0`

Each source file below says at its top that it was changed. `git diff v0.3.0` shows the changes.

- `Cargo.lock`
- `README.md`
- `RELEASE_NOTES.md`
- `crates/gpui/Cargo.toml`
- `crates/gpui/src/color.rs`
- `crates/gpui/src/element.rs`
- `crates/gpui/src/elements/anchored.rs`
- `crates/gpui/src/elements/div.rs`
- `crates/gpui/src/elements/text.rs`
- `crates/gpui/src/gpui.rs`
- `crates/gpui/src/mirror.rs`
- `crates/gpui/src/path_builder.rs`
- `crates/gpui/src/platform.rs`
- `crates/gpui/src/platform/test.rs`
- `crates/gpui/src/platform/test/window.rs`
- `crates/gpui/src/scene.rs`
- `crates/gpui/src/text_system.rs`
- `crates/gpui/src/text_system/bidi_wrap.rs`
- `crates/gpui/src/text_system/line.rs`
- `crates/gpui/src/text_system/line_layout.rs`
- `crates/gpui/src/view.rs`
- `crates/gpui/src/window.rs`
- `crates/gpui/src/window/native_view.rs`
- `crates/gpui_platform_apple/src/text_system.rs`
- `crates/gpui_platform_ios/src/ios/window.rs`
- `crates/gpui_platform_linux/src/linux/headless/window.rs`
- `crates/gpui_platform_linux/src/linux/wayland/client.rs`
- `crates/gpui_platform_linux/src/linux/wayland/window.rs`
- `crates/gpui_platform_linux/src/linux/x11/window.rs`
- `crates/gpui_platform_macos/src/window.rs`
- `crates/gpui_platform_web/src/window.rs`
- `crates/gpui_platform_windows/Cargo.toml`
- `crates/gpui_platform_windows/src/direct_write.rs`
- `crates/gpui_platform_windows/src/events.rs`
- `crates/gpui_platform_windows/src/gpui_platform_windows.rs`
- `crates/gpui_platform_windows/src/touch.rs`
- `crates/gpui_platform_windows/src/window.rs`
- `crates/gpui_renderer_wgpu/src/cosmic_text_system.rs`

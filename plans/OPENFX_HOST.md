# OPENFX_HOST — OpenFX image effects on clips

**Status:** the host crate is implemented on branch `openfx-host`. Nothing
in the app uses it yet (§4).

**Goal:** run OpenFX (OFX) filter plugins, the open standard that DaVinci
Resolve, Nuke and Natron also host, on the clips of the timeline, in the
preview and in the export.

---

## 1. Scope

- OpenFX 1.5 image effects on Linux, Windows and macOS, in the Filter
  context, or General for a plugin that has no Filter.
- CPU rendering of whole RGBA frames, float or 8 bit, premultiplied.
- Out for now: a second mandatory input (transitions), retimers, GPU
  rendering, animated parameters, and plugins that ask for another output
  format. A plugin that cannot work without one of these is refused with a
  reason.
- Overlays and other interacts are not drawn, and the host says so. A plugin
  that offers one still loads. Whether its parameters replace the overlay
  depends on the plugin.

## 2. Design as built (`vv-ofx`)

- `find_bundles(&default_dirs())` lists the `*.ofx.bundle` folders of
  `OFX_PLUGIN_PATH` and of the standard folder of the system.
- `Plugin::load_bundle` loads a library once per process, never unloads it,
  and describes its plugins: id, version, label, group and parameters.
- `Instance::render` takes the frame as the rest of Venturi has it, top row
  first, and flips it, since OpenFX puts the origin at the bottom left. A
  plugin that reports an identity costs no copy, and a failed render leaves
  the frame untouched.
- A plugin marked render-unsafe renders one frame at a time across its
  instances; the others render in parallel, one instance per thread.
- `sys.rs` declares by hand the part of the C API in use, so building needs
  no C++ headers.

## 3. Tests

`vv-ofx-fixture` holds small plugins that the unit tests build and load as a
real bundle. The official example plugins of OpenFX 1.5.1 were also run by
hand on Linux and Windows.

## 4. Next steps

1. An OpenFX filter on a clip: model, project file, undo, preview, export,
   and the parameters in the inspector.
2. GPU rendering, so that a frame does not leave the video card.
3. Out-of-process hosting, so that a crashing plugin does not take the app
   down.

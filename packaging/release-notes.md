<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **glTF (GLB) models.** Open or drop `.glb` files, as KiCad, Blender and many CAD and mesh tools export them.
  - The node tree becomes the model tree. Nodes hidden in the file start hidden.
  - Drawn: triangles and lines, material colours, vertex colours and transparency. Parts placed many times, including GPU-instanced ones, are shared.
  - Meshopt-compressed files open, decoded in parallel. Draco-compressed files are refused with a message.
  - Models are turned from glTF's metres and Y-up into millimetres and Z-up, like the other formats.
  - A mesh has no CAD edges, so the Edges toggle draws its outlines: open borders, and sharp folds.
  - It is fast: a 12.7 MB KiCad board export (1,162 parts) opens in about 30 ms.
  - Not read yet: `.gltf` files with separate `.bin` files, textures, points, skins and animation.
- **Hidden parts stay as ghosts.** A hidden part is drawn faint and see-through, brightest along its outline, so you can still see where it sits. Ghosts can't be clicked: clicks go to what is behind them. Press **G**, or the new toolbar button, to make hidden parts disappear completely instead. A drawing's hidden layers always disappear.
- **Warnings in the status bar.** When a file has content Stepper skips, the status bar shows how many warnings there are. Hover them for the details.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`, `.glb`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |

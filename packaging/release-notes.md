<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **DXF drawings.** Open or drop `.dxf` files, ASCII or binary, from R12 on.
  - Each layer is a tree entry you can hide, isolate or select, with its block references under it. Layers that are off or frozen in the file start hidden.
  - Drawn: lines, arcs, circles, ellipses, splines and wide polylines; solid and pattern hatches; text and multi-line text; blocks with attributes and arrays; dimensions; 3D faces and meshes.
  - A flat drawing opens from the top, in orthographic, on a light sheet.
  - It is fast: a 16 MB board fabrication drawing (1.3M triangles) loads in about 50 ms.
  - Not drawn yet: dashed linetypes (shown solid), lineweights, raster images and ACIS solids.
- **Line picking.** A click within a few pixels of a line selects it.
- **Framing.** The view refits when the window settles to its final size after opening a file, and wide models in orthographic are centred correctly.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |

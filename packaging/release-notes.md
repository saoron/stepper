<!-- Notes for the GitHub release; the workflow fills in {version}.
     Update "What's new" for each release. -->

## What's new

- **AI agents can use Stepper (MCP).** `stepper --mcp` runs the app as a Model Context Protocol server, without a window, so an agent can open STEP, Parasolid, DXF and GLB files and see them.
  - `inspect` lists the assembly tree with ids, names, sizes and positions in millimetres, and searches names.
  - `render` returns images: several views in one call, with parts hidden, isolated, highlighted, framed or exploded.
  - `pick` names the part at a pixel of a render.
  - Files stay loaded between calls: a 104 MB STEP assembly loads in about 200 ms, then two views render in about 50 ms.
  - To set it up, choose **Install MCP for AI agents…** in the new settings menu in the toolbar. It finds Claude Code, Claude Desktop, Codex and Cursor, and can copy the settings for other agents.

## Install

**macOS** (12 or later, Apple silicon or Intel): download **Stepper-{version}-macOS.dmg**, open it and drag Stepper to Applications. The app is signed with a Developer ID and notarized by Apple, so it opens without warnings.

**Windows** (10 or 11, 64-bit): download **Stepper-{version}-Windows-x64.zip**, unzip it and run `Stepper.exe`. It is a single file with nothing to install. The exe is not code-signed yet, so SmartScreen may warn the first time: click **More info › Run anyway**. To open files by double-clicking them, right-click a `.step` (or `.dxf`, `.glb`) file, choose **Open with › Choose another app**, browse to `Stepper.exe` and tick **Always**.

## Downloads

| File | |
|---|---|
| `Stepper-{version}-macOS.dmg` | macOS, drag-to-install disk image |
| `Stepper-{version}-macOS.zip` | macOS, the same app zipped |
| `Stepper-{version}-Windows-x64.zip` | Windows, `Stepper.exe` |

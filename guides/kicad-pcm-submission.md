# Native KiCad package verification and catalog submission

The [editor guide](../plugins/kicad-native/README.md) covers building and installing a local package. A successful dry run produces test artifacts only. Public downloads and catalog installation still require independent validation.

## Release artifacts

Each stable version produces a ZIP and a matching metadata file for each OS and CPU. For example, the Windows x64 pair is `boardproof-kicad-1.0.0-x86_64-pc-windows-msvc.zip` and `boardproof-kicad-1.0.0-x86_64-pc-windows-msvc-metadata.json`.

The identifier is specific to the OS and CPU so updates cannot switch architectures. The platform filter alone cannot select a CPU. Keep these identifiers stable across upgrades and verify the target in the package name.

1. Run the release workflow with publication disabled. Check all six native jobs, the CLI jobs, release assembly and live macOS acceptance. The native jobs require a matching executable version, architecture, current license notices and official schema validation. Mac executables are signed ad hoc before packaging.
2. Verify each ZIP and its metadata against `SHA256SUMS.txt`. Confirm that the metadata points to the exact archive and matches its size and SHA-256. Check that the ZIP contains one native editor, manifests, icons, licenses and notices. Test executable permission after real PCM installation.
3. On clean supported systems, use **Install from File** and run the [editor checks](../plugins/kicad-native/README.md#install-and-verify). Record OS, CPU, KiCad version, first launch, selection, saved-file behavior, update and rollback. The macOS workflow stages ZIP contents directly to exercise both editor versions. This does not establish PCM extraction behavior or public Gatekeeper acceptance.

## Official catalog

Before submission, verify the [KiCad add-on requirements](https://dev-docs.kicad.org/en/addons/) and confirm the catalog accepts architecture-specific native packages. After publication, download and verify the public assets. For each accepted identifier, prepare `packages/<identifier>/metadata.json` from its matching release metadata and include the [package icon](../plugins/kicad-native/resources/icon.png). Run the upstream validator and test a clean catalog install before announcing availability.

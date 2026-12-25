# Fixture generation

`../fixtures/route_path.json` holds differential fixtures produced by running
Pele's render-time `routePath` edge smoothing. To regenerate:

```console
git clone https://github.com/obsidianmd/pele /tmp/pele-src
cd /tmp/pele-src && git checkout 3a2f075ee0c3d914f0fad3545fc0f193693975ac
cp <this-repo>/crates/merman-render-flow/tests/gen/route_path_gen.ts harness/
bun harness/route_path_gen.ts <this-repo>/crates/merman-render-flow/tests/fixtures
```

The generator imports `src/svg/edges.ts` relative to the pele clone root and
runs each case twice, refusing nondeterministic output.

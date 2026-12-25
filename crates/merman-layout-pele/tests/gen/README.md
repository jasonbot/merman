# Fixture generation

`../fixtures/*.json` are differential fixtures produced by running Pele's own
layout engine. To regenerate:

```console
git clone https://github.com/obsidianmd/pele /tmp/pele-src
cd /tmp/pele-src && git checkout 3a2f075ee0c3d914f0fad3545fc0f193693975ac
cp <this-repo>/crates/merman-layout-pele/tests/gen/gen.ts harness/gen.ts
bun harness/gen.ts <this-repo>/crates/merman-layout-pele/tests/fixtures
```

`gen.ts` imports Pele's `src/layout/` sources relative to the pele clone root
and runs each seeded case twice, refusing nondeterministic output. Any bun or
Node-with-TypeScript runtime that resolves those imports works.

# Embedded Swagger UI Assets (`swagger-ui-dist`)

This directory bundles the official upstream [`swagger-ui-dist`](https://www.npmjs.com/package/swagger-ui-dist)
distribution (**v5.18.2**, Apache-2.0 — see [`LICENSE`](LICENSE)) for offline
serving from a read-only `AWBP` flash partition via `net-http-swagger` /
`net-http-assets`.

Nothing here is compiled into firmware `.rodata` (`include_bytes!` is never
used). Instead, `cargo sdk-flash pack` / `sdk_pack_web_assets` gzips and packs
`dist/` into either:

- the shared `web` partition under `/docs` (`[package.metadata.sdk.web] swagger = true`), or
- a dedicated `swagger` partition (`[package.metadata.sdk.swagger]`).

## Files in `dist/`

- `index.html`: minimal offline loader referencing `./swagger-ui.css` and
  `./swagger-ui-bundle.js`, fetching `<docs_path>/openapi.json` (or `?url=...`).
- `swagger-ui.css`: official stylesheet from `swagger-ui-dist@5.18.2`.
- `swagger-ui-bundle.js`: official JS bundle from `swagger-ui-dist@5.18.2`.

## Updating

Replace the files in `dist/` and `LICENSE` from the desired `swagger-ui-dist`
release:

```powershell
$ver = "5.18.2"
Invoke-WebRequest -UseBasicParsing "https://unpkg.com/swagger-ui-dist@$ver/swagger-ui-bundle.js" -OutFile "resources/swagger/dist/swagger-ui-bundle.js"
Invoke-WebRequest -UseBasicParsing "https://unpkg.com/swagger-ui-dist@$ver/swagger-ui.css" -OutFile "resources/swagger/dist/swagger-ui.css"
Invoke-WebRequest -UseBasicParsing "https://unpkg.com/swagger-ui-dist@$ver/LICENSE" -OutFile "resources/swagger/LICENSE"
```

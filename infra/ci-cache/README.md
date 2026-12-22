# cielon-ci-cache

Alchemy stack managing the Cloudflare Worker at `https://ci-cache.cielon.dev` backed by the `cielon-ci-sccache` R2 bucket.

- `GET`/`HEAD` on `/sccache/*`, `/tools/*`, `/blobs/*`: public read-only (safe for PRs and external forks with zero GitHub secrets).
- `PUT`/`MKCOL`/`DELETE`: requires `Authorization: Bearer <CI_CACHE_WRITE_TOKEN>` (configured in the protected `ci-cache`, `apple-release`, and `android-release` GitHub environments).

## Deploy

```bash
cd infra/ci-cache
bun install
CI_CACHE_WRITE_TOKEN=... bun run deploy
```

On a fresh account where `cielon-ci-sccache` does not yet have a retention rule, add the 30-day expiration lifecycle rule once:

```bash
wrangler r2 bucket lifecycle add cielon-ci-sccache expire-30d "" --expire-days 30
```

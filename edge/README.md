# Cielon service development

The checked-in Worker configurations support local development and dry runs. Run `npm ci` in both `edge` and `edge/vault`. Use `npm run dev` in `edge` for local development and `npm run build` in either directory to check packaging without deploying.

For hosting, supply private configurations for the service and vault with your own database, buckets, routes, authentication credentials and GitHub App. The admin and public page handlers expect separate subdomains. Keep the vault's `GITHUB_APP_SLUG` in sync with the installation. Only grant the App access to intended repositories. The [website](../apps/cielon-site) has its own deployment.

Desktop sign-in requires [an explicitly configured build](../apps/zgx/README.md#running-it). Cloud runner bootstrap and headless development use `CIELON_EDGE_URL`. Keep tokens outside Git. To use a development identity with a local test backend, set `CIELON_EDGE_TOKEN` explicitly. Existing Zeron credentials and service environment variables are ignored.

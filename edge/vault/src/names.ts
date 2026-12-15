import type { VaultProviderId, VaultScope } from "./api";
import type { Env } from "./env";

export const devicesName = (principalId: string, scope: VaultScope = "personal"): string =>
  scope === "org" ? `vault-org-devices/${principalId}` : `dev1/${principalId}`;

export const accountName = (
  principalId: string,
  provider: VaultProviderId,
  scope: VaultScope = "personal"
): string =>
  scope === "org" ? `vault-org/${principalId}/${provider}` : `acct1/${principalId}/${provider}`;

export const connectionsName = (principalId: string, scope: VaultScope = "personal"): string =>
  scope === "org" ? `vault-org-conn/${principalId}` : `conn1/${principalId}`;

export const devicesStub = (env: Env, principalId: string, scope: VaultScope = "personal") =>
  env.VAULT_DEVICES.get(env.VAULT_DEVICES.idFromName(devicesName(principalId, scope)));

export const accountStub = (env: Env, principalId: string, provider: VaultProviderId, scope: VaultScope = "personal") =>
  env.VAULT_ACCOUNTS.get(env.VAULT_ACCOUNTS.idFromName(accountName(principalId, provider, scope)));

export const connectionsStub = (env: Env, principalId: string, scope: VaultScope = "personal") =>
  env.VAULT_CONNECTIONS.get(env.VAULT_CONNECTIONS.idFromName(connectionsName(principalId, scope)));

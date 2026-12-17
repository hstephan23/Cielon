// One-time maintainer step. Never place private signing material in the checkout.
import { generateKeyPairSync } from 'node:crypto'
import { mkdirSync, writeFileSync, existsSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'
const dir = join(homedir(), '.config', 'cielon-community')
const destination = new URL('../crates/update/src/community.pub',import.meta.url)
if (existsSync(destination)) throw Error('The Community public key is already pinned')
mkdirSync(dir,{recursive:true,mode:0o700})
const {privateKey, publicKey}=generateKeyPairSync('ed25519')
writeFileSync(join(dir,'release-ed25519.pem'),privateKey.export({format:'pem',type:'pkcs8'}),{mode:0o600,flag:'wx'})
writeFileSync(destination,Buffer.from(publicKey.export({format:'jwk'}).x,'base64url').toString('hex')+'\n',{flag:'wx'})

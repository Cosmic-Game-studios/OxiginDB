'use strict';
// This step never starts a program from the build artifact.
const crypto = require('node:crypto');
const fs = require('node:fs');
const publicKey = '271acd04deebd3c7ac1203a8a32d1581e664612adf505e5d75ab2d358f45d784';
const key = crypto.createPrivateKey({
    key: Buffer.from(process.env.OXIGIN_SECURITY_SIGNING_KEY, 'base64'),
    type: 'pkcs8', format: 'der'
});
const verify = crypto.createPublicKey(key);
const actual = Buffer.from(verify.export({format: 'jwk'}).x, 'base64url').toString('hex');
if (key.asymmetricKeyType !== 'ed25519' || actual !== publicKey) throw Error('Unexpected release key');
const message = fs.readFileSync('message.json', 'utf8');
const data = Buffer.from(message, 'utf8');
const signature = crypto.sign(null, data, key);
if (!crypto.verify(null, data, verify, signature)) throw Error('Failed to validate release');
fs.writeFileSync('release-output/oxigin-channel.json',
    JSON.stringify({message, signature: signature.toString('hex')}), {flag: 'wx'});

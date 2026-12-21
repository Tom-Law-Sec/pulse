# Security and privacy

Pulse is a single-owner tracker. A paired device can read and modify shared records. Pair only your own devices, protect your phone with a screen lock and keep your server private. Use Android 0.1.7 or later and the matching [server instructions](docs/SELF_HOSTING.md).

## Trust boundaries

- Sync uses TLS certificate pinning. Keep the QR and pairing line private. A new code invalidates its predecessor.
- The server stores synced records in local SQLite files. Use disk encryption, a dedicated account and encrypted backups. Treat the hub as trusted with your tracker data.
- The installer enables neither agent tools nor root execution. Local Hermes is a separate advanced configuration.
- Direct cloud chat is optional. Only explicitly selected models receive text. Keys are stored in private server files. Key holders can incur usage charges. Rotate a key at its provider if exposed.
- Notebook addresses require HTTPS. Review the origin before uploading documents.
- For release builds, remap absolute compiler paths and screen the actual APK and web bundle. Never commit signing material, local server state, personal exports or unredacted logs.

## Reporting

Use GitHub's private vulnerability reporting option if enabled. Otherwise request a private contact channel in a public issue without posting sensitive details. Include the version and minimal steps using synthetic data. Never include a pairing code, key, database, personal record or real server address.

# Licences, privacy and distribution

Status of what this project can and can't say about distributing Pulse. Sources were read on 22 December 2026. This is not legal advice, and it does not claim compliance with any law or store policy.

## What leaves the phone

| Data | Goes to | When |
| --- | --- | --- |
| Tracker records, including health and finance entries | The owner's own hub, over certificate-pinned TLS | Only after pairing |
| Calendar events | The owner's CalDAV server | Only after connecting an account |
| A barcode | Open Food Facts | When looking up a product |
| Chat text, at most 12 recent entries | The chosen cloud model | Only if the owner sets up a provider and selects it |
| Nothing | The project's authors | There is no account, analytics or crash reporting |

Records stay until they are deleted. **Settings → Data** exports everything to one file, which is not encrypted, and deletes the data on the phone. The hub keeps its own copy until its data folder is removed. Unpairing deletes nothing on either side.

## Three cases

**Private use.** No blocker found.

**Public source and APKs on GitHub.** The code is GPL-3.0-or-later, and `LICENSE` holds the text. An APK has to come with its corresponding source ([GPL section 6](https://www.gnu.org/licenses/gpl-3.0.en.html)): tag the exact commit of every release. Still open:

- The in-app list names each dependency and its licence, but doesn't include the licence texts or notices, and it omits the AndroidX libraries that Tauri brings in.
- Exercise texts under CC BY-SA need a link to the licence and a note that they were changed ([CC BY-SA 4.0 section 3](https://creativecommons.org/licenses/by-sa/4.0/legalcode.en)). **Settings → Licences** has both. Check that this is enough for each exercise's page.
- Android developer verification starts on 30 September 2026 in Brazil, Indonesia, Singapore and Thailand and expands worldwide in 2027. Apps from unregistered developers then install through an "advanced flow" ([Android](https://developer.android.com/developer-verification/guides)).

**Google Play or another store.** Not ready. On top of the above it needs:

- A privacy policy, and a detailed justification for every health permission ([Health permissions](https://support.google.com/googleplay/android-developer/answer/12991134?hl=en)).
- A Data safety form. Data sent off the device counts as collected unless it is end-to-end encrypted. Sync to the owner's own server is not addressed there ([Data safety](https://support.google.com/googleplay/android-developer/answer/10787469?hl=en)).
- A declaration with a video for each foreground service type. `remoteMessaging` is described as relaying text messages to another device, so it is doubtful that Wren's message stream qualifies ([Foreground services](https://support.google.com/googleplay/android-developer/answer/13392821?hl=en)).
- Another way to stay connected, if the direct request for a battery exemption is not allowed ([Doze](https://developer.android.com/training/monitoring-device-state/doze-standby)).

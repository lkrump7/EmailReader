# Email Reader

A local Rust web reader for Gmail newsletters and news labels.

## Run

1. Create a Google OAuth desktop or web client with redirect URI:

   `http://127.0.0.1:3000/oauth/callback`

2. Start the app:

   ```powershell
   cargo run
   ```

3. Open `http://127.0.0.1:3000/settings`, paste the Google client ID and client secret, save them, connect Gmail, choose labels, and run a sync.

The app stores content in `data/email_reader.sqlite` and stores Gmail OAuth credentials/tokens in the OS credential store. `.env` is optional and can still provide defaults for advanced local setups.

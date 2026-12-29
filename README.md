<p align="center">
  <img src="resources/linux/dev.joedoe.joelive.svg" width="112" height="112" alt="Joelive icon">
</p>

<h1 align="center">Joelive</h1>

<p align="center">
  <b>A native streaming app for Linux.</b><br>
  Based on <a href="https://github.com/midudev/midulive">Midulive</a> by midudev, which is for macOS.
</p>

Joelive is a fork of Midulive with its own Linux engine: PipeWire and the desktop portal for the screen, GStreamer and VA-API for video, Vulkan for the canvas. It is not the official Midulive app nor endorsed by its author.

## What works

- **Several destinations at once**: Twitch, YouTube, Kick, X, Facebook, LinkedIn or any RTMP server. Encoded once, sent to all.
- **Vertical canvas**: a second picture, 1080×1920, 720×1280 or 4:5, with its own position, crop and visibility for every source, sent to Instagram, TikTok or a second YouTube signal while the landscape one goes to the rest. It can be recorded too, to a second MP4 next to the main one, ready for Shorts or Reels. Turn it on in Settings › Video.
- **Sources**: screen or window, cameras, video files, images, text, countdowns, lower thirds, chat and Twitch alerts (followers, bits, raids, subscriptions and gifts, with a sound and your own picture, GIF or video).
- **Camera background removal** without a green screen, on your own computer.
- **Scenes** with cut, fade, fade to black or move transitions.
- **Weather, latest follower and latest subscriber** as on-screen labels. The weather comes from Open-Meteo, with no account.
- **Chat reader**: reads the chat aloud with a natural voice (Piper, downloaded once, works offline) that goes into the stream, in Spanish, Catalan or English. Falls back to the desktop voice.
- **Soundboard** with shortcuts that also work from other apps on GNOME. Eight sounds come built in.
- **Voice**: a low-cut filter and a compressor on the mic, and a leveler that keeps your voice at the same volume whether you speak softly, loudly, close or far. It holds still in silence, so room noise is not raised.
- **Profiles**: each one keeps its own scenes, quality, audio and soundboard. Start one from the current profile or from scratch. Export one to a single file, with the pictures, videos and sounds it uses and no keys or accounts, and import it on another computer. Or upload it to a hidden Joelive folder in your Google Drive and bring it from there on the other one.
- **Pause the recording** and go on in the same file, with no gap.
- **Ready-made scenes**: "Starting soon" with a countdown, "Be right back" with the chat, and "Stream ended", from the + button of Scenes.
- **Effects for any picture source**: chroma key, blurred or removed camera background, brightness, contrast, saturation, temperature, sharpness, vignette, mirror, round shapes with border (plain or with a turning light) and shadow, and looks such as cinema, warm, cool, VHS, pixel or glitch.
- **Music visualizer** that follows what's playing on the stream.
- **Now playing**: the song from Spotify, the browser or any player on your computer, with no accounts or outside services.
- **Replays** of the last 5 to 30 seconds, at normal speed or in slow motion, and optionally saved as a clip.
- **Web pages as a source**: alerts, widgets and overlays from StreamElements or any URL or local HTML file, with a transparent background and your own CSS. The page is drawn by WebKitGTK in a separate process; its sound goes straight into the stream mix, through an audio output of its own, and not to your speakers.
- **Recording** to MP4, with or without streaming, in its own quality (or the same as the stream).
- **Dynamic bitrate**: lowers the video bitrate when the connection struggles and raises it back afterwards.
- **Import from OBS**: scenes, sources and settings (`joelive --import-obs --dry-run` shows what it would do).
- In **English and Spanish**.

## What doesn't work yet

- HEVC and Twitch Enhanced Broadcasting.
- Mouse buttons as shortcuts.
- Signing in to YouTube needs your own Google OAuth client (Settings › Stream); a stream key always works. The `.deb` of the releases can sign in to Twitch; a build of your own needs a Twitch Client ID (`MIDULIVE_TWITCH_CLIENT_ID` at build time, or `~/.config/Joelive/twitch-client-id`).

## Install

On Ubuntu 24.04 or later, with Wayland and PipeWire:

```sh
sudo apt install ./joelive_0.1.15_amd64.deb
```

Video is encoded on the GPU through VA-API (Intel and AMD) and on the CPU with x264 when that isn't available. Very recent Intel GPUs may need a newer `intel-media-va-driver` than the one in Ubuntu 24.04.

## Build from source

```sh
sudo apt install build-essential clang pkg-config libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  libwayland-dev libxkbcommon-dev libxkbcommon-x11-dev libfontconfig-dev libvulkan-dev
cargo build --release
scripts/package-deb.sh        # dist/joelive_<version>_<arch>.deb
```

## Files

- Settings: `~/.config/Joelive/config.json`. It holds your stream keys: don't share it.
- Log: `~/.local/state/Joelive/joelive.log`.

## License

[GNU GPL v3](LICENSE) with the [additional terms](NOTICE.md) of Midulive. Based on Midulive by midudev (https://github.com/midudev/midulive). Third-party notices are in [THIRD_PARTY_LICENSES.md](THIRD_PARTY_LICENSES.md); platform logos are trademarks of their owners.

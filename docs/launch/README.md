# Recording tools

For an example you can try on your Mac, use the [sample files and requests](../demo/). For a release, use the [macOS release checklist](release-checklist.md).

The tools in [scripts/launch](../../scripts/launch/) record a set of tasks and cut the footage into a 30-second video. Keep the original recordings if you want to show elapsed time. The edited video can omit waits, hold a frame or change playback speed.

## Test the tools

`make test-launch` uses fake apps, test patterns and temporary files. It never drives your Mac. Install Python 3.11 or later with NumPy and Pillow, plus FFmpeg with ffprobe and libx264, to run the media tests.

## Record a set of tasks

Use a separate test account with Wingsuit running and the `wingsuit` command on your path. Close unrelated windows and silence notifications. **Both rehearsal and recording replace the contents of `~/WingsuitTests/launch`** and open the sample files. Use only fictional data. Wingsuit can send, delete or purchase immediately. Pressing Esc twice cancels pending work only.

1. Run `make launch-music` to generate the soundtrack and `scripts/launch/shoot.sh --preflight` to check prerequisites.
2. Run `scripts/launch/shoot.sh --set simple --rehearse`. This sends dry-run requests with the sample windows open.
3. Run `scripts/launch/shoot.sh --set simple` and follow the prompts. The recorder captures the main display by default. Use `--region x,y,w,h` to limit the recording area.

The [take definitions](../../scripts/launch/takes.toml) specify the windows, requests and keyboard cues. The simple set uses six individual requests. The full set also includes a choice between dates, a manual stop, teach mode and a separate Claude Code session with Wingsuit configured as an MCP server. Skip a cue with **s** followed by **Enter** if the expected event never occurs.

## Review the recording

The script saves raw footage and timestamps to `~/Movies/WingsuitLaunch/raw`, writes `docs/launch/shoot-log.md`, and updates the selected edit list in place. The log and updated list can contain local paths and captured text. Keep them private. Review any footage for personal information before sharing it.

See the [rendering guide](media/) for formats, captions, soundtrack and timing.

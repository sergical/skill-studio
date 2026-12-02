# Launch and team-pack videos: audio credits

All audio was generated with the ElevenLabs API on 2026-11-17 under the
account's Creator plan. ElevenLabs music terms (https://elevenlabs.io/music-terms)
allow commercial online use, social media and advertising included, with no
attribution on Starter and above. Prompts may not name real artists, and none do.

| File (capture/public/launch/audio/)                                  | Source                                 | Model                   | Prompt summary                                                                                                                                                                                               | Edit                                                                    |
| -------------------------------------------------------------------- | -------------------------------------- | ----------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------- |
| launch-music.mp3                                                     | Eleven Music `POST /v1/music`, seed 19 | music_v2_5              | Upbeat disco house, 126 BPM, A minor; pulsing synth intro, punchy kick, funky bassline, bright chord stabs, one final hit. The third track: 128 BPM techno was too aggressive, 124 BPM deep house too mellow | High shelf −4 dB above 6 kHz                                            |
| author-music.mp3                                                     | Eleven Music, seed 17                  | music_v2_5              | Playful nu-disco, 120 BPM, C major; plucky intro, slap-bass groove, outro hit                                                                                                                                | Intro (0–16.05 s) raised 8 dB, eased into the groove at 16.53 s         |
| team-music.mp3                                                       | Eleven Music, seed 23                  | music_v2_5              | Warm upbeat electronic pop, 120 BPM, G major; marimba, soft kick, final chord                                                                                                                                | None                                                                    |
| sfx-*.mp3 (click, whoosh, pop, chime, impact, tick, swoosh-up, thud) | ElevenLabs `POST /v1/sound-generation` | eleven_text_to_sound_v3 | Short clean UI sounds                                                                                                                                                                                        | Peak-normalised to −3 dBFS; lead silence trimmed from click, tick, thud |

The full composition plans and the beat analysis are in the video thread, and
each composition's header states its trim and beat grid.

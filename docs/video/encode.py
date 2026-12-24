"""Makes the mp4 from render.mjs's pictures and sound.mjs's wav, with Blender's encoder:
blender -b --factory-startup -P docs/video/encode.py -- FRAMES SOUND.wav OUT.mp4
"""
import os
import sys

import bpy

frames, sound, out = sys.argv[sys.argv.index("--") + 1:]
names = sorted(f for f in os.listdir(frames) if f.endswith(".jpg"))
scene = bpy.context.scene
scene.render.resolution_x, scene.render.resolution_y = 1920, 1080
scene.render.resolution_percentage = 100
scene.render.fps = 30
scene.frame_start, scene.frame_end = 1, len(names)
scene.view_settings.view_transform = "Standard"
scene.sequencer_colorspace_settings.name = "sRGB"

strips = scene.sequence_editor_create().strips
film = strips.new_image("film", os.path.join(frames, names[0]), 1, 1)
for name in names[1:]:
    film.elements.append(name)
film.frame_final_duration = len(names)
strips.new_sound("sound", sound, 2, 1)

image = scene.render.image_settings
if hasattr(image, "media_type"):
    image.media_type = "VIDEO"
image.file_format = "FFMPEG"
ff = scene.render.ffmpeg
ff.format, ff.codec = "MPEG4", "H264"
# Under 10 MB, the limit for a video on GitHub.
ff.constant_rate_factor = "NONE"
ff.video_bitrate, ff.minrate, ff.maxrate, ff.buffersize = 1200, 0, 6000, 6000
ff.ffmpeg_preset = "BEST"
ff.gopsize = 30
ff.audio_codec, ff.audio_bitrate = "AAC", 192
scene.render.filepath = out
scene.render.use_file_extension = False
bpy.ops.render.render(animation=True)

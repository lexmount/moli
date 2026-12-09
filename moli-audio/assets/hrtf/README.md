# IRCAM Listen impulse responses

The public-domain samples in `irc-composite-c-r0195.pcm` come from Chris Rogers's
averaged WebKit responses derived from the IRCAM Listen HRTF database. The
[pinned Gecko source](https://raw.githubusercontent.com/mozilla/gecko-dev/e54774d57370147c8afa66dec3e4f726647c7e40/dom/media/webaudio/blink/IRC_Composite_C_R0195-incl.cpp)
includes the public-domain notice for the samples.

The file contains 187 left-ear responses of 256 signed 16-bit little-endian
samples at 44,100 Hz. Elevations run from −45° to +90° in 15° steps. Each elevation
stores uniformly spaced azimuths starting straight ahead and advancing toward
the left ear. The right-ear response uses the mirrored angle.

To reproduce the file from the pinned source, run
`python3 pack.py IRC_Composite_C_R0195-incl.cpp irc-composite-c-r0195.pcm`
from this directory. The script checks the source hash and measurement order.

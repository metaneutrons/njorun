#!/usr/bin/env python3
"""Regenerate the original, font-independent Njörun SVG identity."""
from pathlib import Path
import os

os.chdir(Path(__file__).resolve().parents[2])
# Original vector geometry. No font or third-party illustration is embedded.
mark = '''<g id="northern-window">
  <rect x="28" y="28" width="264" height="264" rx="72" fill="#142d3a"/>
  <g id="folded-n" transform="translate(-7.5 -4.5)">
    <path d="M82 222V121L131 82V183Z" fill="#75e0c2"/>
    <path d="M131 82L222 184V237L131 135Z" fill="#46bfae"/>
    <path d="M222 184V109L253 84V212L222 237Z" fill="#a8eee1"/>
    <path d="M82 222L131 183L167 223L139 247H107Z" fill="#c5f3e8"/>
  </g>
  <path d="M58 257Q152 303 261 253" fill="none" stroke="#294b57" stroke-width="3" stroke-linecap="round"/>
</g>'''
word = '''<g id="wordmark" fill="none" stroke="{ink}" stroke-width="7.5" stroke-linecap="round" stroke-linejoin="round">
  <path d="M4 62V4L47 62V4"/>
  <path d="M69 25V68Q69 80 56 80"/>
  <path d="M91 43Q91 23 109 23Q127 23 127 43Q127 63 109 63Q91 63 91 43Z"/>
  <path d="M149 62V25M149 38Q155 23 170 25"/>
  <path d="M192 25V47Q192 63 207 63Q223 63 223 47V25M223 47V62"/>
  <path d="M245 62V25M245 39Q245 23 262 23Q278 23 278 39V62"/>
</g>
<g fill="{ink}"><circle cx="69" cy="7" r="4.5"/><circle cx="99" cy="7" r="4"/><circle cx="119" cy="7" r="4"/></g>'''
Path('assets/brand/mark.svg').write_text('<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 320 320" role="img" aria-labelledby="title"><title id="title">Njörun — northern window</title>'+mark+'</svg>\n')
for variant, ink in [('dark','#edf8f5'),('light','#17323d')]:
 svg=f'''<svg xmlns="http://www.w3.org/2000/svg" width="760" height="280" viewBox="0 0 760 280" role="img" aria-labelledby="title description">
<title id="title">Njörun</title><desc id="description">An aurora-green folded N in a rounded northern window.</desc>
<g transform="translate(10 10) scale(.8125)">{mark}</g>
<g transform="translate(332 89) scale(1.23)">{word.format(ink=ink)}</g>
</svg>\n'''
 Path(f'assets/brand/wordmark-{variant}.svg').write_text(svg)
boot=f'''<svg xmlns="http://www.w3.org/2000/svg" width="480" height="480" viewBox="0 0 480 480" role="img" aria-labelledby="title description">
<title id="title">Njörun</title><desc id="description">Njörun startup artwork. Northern window and outlined wordmark on midnight blue.</desc>
<rect width="480" height="480" fill="#0c1d27"/>
<g transform="translate(112 53) scale(.8)">{mark}</g>
<g transform="translate(127 332) scale(.8)">{word.format(ink='#edf8f5')}</g>
</svg>\n'''
Path('assets/brand/boot.svg').write_text(boot)

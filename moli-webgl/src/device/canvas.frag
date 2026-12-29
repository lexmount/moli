#version 300 es
precision highp float;
precision highp int;
uniform highp usampler2D baseImage;
uniform highp usampler2D tails;
uniform highp usampler2D samples;
uniform bool flipY;
uniform bool premultiply;
out vec4 result;

uvec2 entry(uint index) {
    return texelFetch(samples, ivec2(index % 1024u, index / 1024u), 0).rg;
}

void main() {
    ivec2 p = ivec2(gl_FragCoord.xy);
    if (flipY) p.y = textureSize(baseImage, 0).y - 1 - p.y;
    uvec4 dst = texelFetch(baseImage, p, 0);
    uint tail = texelFetch(tails, p, 0).r;
    uint count = tail >> 24u;
    if (count != 0u) {
        uint link = entry(tail & 0xffffffu).g;
        for (uint i = 0u; i < count; ++i) {
            uvec2 item = entry(link & 0xffffffu);
            link = item.g;
            // Match CanvasLayer::composite, including Vello's lowp rounding
            // and conversion back to straight alpha after each individual draw.
            uvec4 color = (uvec4(item.r) >> uvec4(0, 8, 16, 24)) & 255u;
            uvec4 src = (color * (link >> 24u) + 255u) >> 8u;
            if (src.a == 0u) continue;
            src.rgb = (src.rgb * 255u + src.a / 2u) / src.a;
            uint s = src.a * 255u;
            uint d = dst.a * (255u - src.a);
            uint total = s + d;
            dst.rgb = (src.rgb * s + dst.rgb * d + total / 2u) / total;
            dst.a = (total + 127u) / 255u;
        }
    }
    if (premultiply) dst.rgb = (dst.rgb * dst.a + 127u) / 255u;
    result = vec4(dst) / 255.0;
}

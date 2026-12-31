// Multi-layer / cross-DPI WGC backdrop compositor quad shader (D3D11 SM 5.0).

cbuffer QuadCB : register(b0) {
    float4 dstRect;
    float4 srcRect;
};

Texture2D<float4> srcTex : register(t0);
SamplerState linClamp : register(s0);

struct VSOut {
    float4 pos : SV_Position;
    float2 uv  : TEXCOORD0;
};

VSOut vs_quad(uint id : SV_VertexID) {
    float2 c = float2((id & 1u) != 0u ? 1.0 : 0.0, (id & 2u) != 0u ? 1.0 : 0.0);
    float2 p = lerp(dstRect.xy, dstRect.zw, c);
    VSOut o;
    o.pos = float4(p.x * 2.0 - 1.0, 1.0 - p.y * 2.0, 0.0, 1.0);
    o.uv = lerp(srcRect.xy, srcRect.zw, c);
    return o;
}

float4 ps_quad(VSOut i) : SV_Target {
    return srcTex.SampleLevel(linClamp, saturate(i.uv), 0);
}

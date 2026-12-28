// The small picture for the tray: the logo of the app, a desk from above with somebody on either side.
// `scripts/make_app_icons.py` draws the large ones. Here the straight edges fall on whole pixels, or the gaps blur.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

// How much of a pixel the picture covers, from 0 to 255, in a picture of `size` by `size`.
static inline uint8_t cowork_mark(size_t size, size_t px, size_t py) {
    size_t gap = size < 27 ? 1 : (size + 9) / 18;
    size_t thick = (size + 4) / 9 * 2;
    thick += (size - thick) % 2;
    float side = (float)size, edge = (float)gap, top = (float)((size - thick) / 2), low = top + (float)thick;
    float radius = (side - 2 * edge) / 4;
    int hits = 0;
    for (int i = 0; i < 16; i++) {
        float x = (float)px + ((float)(i % 4) + 0.5f) / 4, y = (float)py + ((float)(i / 4) + 0.5f) / 4;
        bool desk = x >= edge && x <= side - edge && y >= top && y <= low;
        // One sits above the left end, the other below the right end.
        bool above = y <= top - edge, below = y >= low + edge;
        float dx = x - (above ? edge + radius : side - edge - radius), dy = above ? y - top + edge : y - low - edge;
        if (desk || ((above || below) && dx * dx + dy * dy <= radius * radius)) hits++;
    }
    return (uint8_t)(hits * 255 / 16);
}

// A pixel of the app's icon as 0xAARRGGBB, drawn like `assets/logo/logo.svg` on its tile of 1024 by 1024.
static inline uint32_t cowork_app_icon(size_t size, size_t px, size_t py) {
    int tile = 0, dark = 0, light = 0;
    float step = 1024.0f / (float)size;
    for (int i = 0; i < 16; i++) {
        float x = ((float)px + ((float)(i % 4) + 0.5f) / 4) * step, y = ((float)py + ((float)(i / 4) + 0.5f) / 4) * step;
        float cx = x < 232 ? 232 - x : x > 792 ? x - 792 : 0, cy = y < 232 ? 232 - y : y > 792 ? y - 792 : 0;
        if (cx * cx + cy * cy > 232 * 232) continue;
        tile++;
        float above = (x - 354) * (x - 354) + (y - 406) * (y - 406), below = (x - 670) * (x - 670) + (y - 618) * (y - 618);
        if ((y <= 406 && above <= 162 * 162) || (x >= 192 && x <= 832 && y >= 440 && y <= 584)) dark++;
        else if (y >= 618 && below <= 162 * 162) light++;
    }
    if (!tile) return 0;
    int plain = tile - dark - light;
    uint32_t r = (uint32_t)((plain * 0xD3 + dark * 0x2F + light * 0xFA) / tile);
    uint32_t g = (uint32_t)((plain * 0x92 + dark * 0x23 + light * 0xF5) / tile);
    uint32_t b = (uint32_t)((plain * 0x61 + dark * 0x18 + light * 0xEE) / tile);
    return (uint32_t)(tile * 255 / 16) << 24 | r << 16 | g << 8 | b;
}

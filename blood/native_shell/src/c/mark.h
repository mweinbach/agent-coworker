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
// Up to 32 pixels the mark is larger, with a slimmer desk and wider gaps, as in `scripts/make_app_icons.py`.
static inline uint32_t cowork_app_icon(size_t size, size_t px, size_t py) {
    int tile = 0, person = 0, desk = 0, agent = 0;
    float step = 1024.0f / (float)size;
    bool tiny = size <= 32;
    float left = tiny ? 148 : 192, right = 1024 - left, radius = tiny ? 180 : 162;
    float top = tiny ? 384 : 406, bottom = 1024 - top, high = tiny ? 448 : 440, low = 1024 - high;
    for (int i = 0; i < 16; i++) {
        float x = ((float)px + ((float)(i % 4) + 0.5f) / 4) * step, y = ((float)py + ((float)(i / 4) + 0.5f) / 4) * step;
        float cx = x < 232 ? 232 - x : x > 792 ? x - 792 : 0, cy = y < 232 ? 232 - y : y > 792 ? y - 792 : 0;
        if (cx * cx + cy * cy > 232 * 232) continue;
        tile++;
        float ax = x - left - radius, ay = y - top, bx = x - right + radius, by = y - bottom;
        if (ay <= 0 && ax * ax + ay * ay <= radius * radius) person++;
        else if (x >= left && x <= right && y >= high && y <= low) desk++;
        else if (by >= 0 && bx * bx + by * by <= radius * radius) agent++;
    }
    if (!tile) return 0;
    int plain = tile - person - desk - agent;
    uint32_t r = (uint32_t)((plain * 0x1F + person * 0x3A + desk * 0xF6 + agent * 0xE0) / tile);
    uint32_t g = (uint32_t)((plain * 0x19 + person * 0x8C + desk * 0xEC + agent * 0xA0) / tile);
    uint32_t b = (uint32_t)((plain * 0x13 + person * 0x9B + desk * 0xE0 + agent * 0x70) / tile);
    return (uint32_t)(tile * 255 / 16) << 24 | r << 16 | g << 8 | b;
}

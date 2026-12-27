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

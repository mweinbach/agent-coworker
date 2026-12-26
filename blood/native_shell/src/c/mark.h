// The small picture for the tray: a folder with a prompt in it, as in the icon of the app.
#pragma once
#include <math.h>
#include <stddef.h>
#include <stdint.h>

static inline float cowork_box(float x, float y, float cx, float cy, float w, float h, float r) {
    float dx = fabsf(x - cx) - w / 2 + r, dy = fabsf(y - cy) - h / 2 + r;
    float ox = fmaxf(dx, 0), oy = fmaxf(dy, 0);
    return sqrtf(ox * ox + oy * oy) + fminf(fmaxf(dx, dy), 0) - r;
}

static inline float cowork_line(float x, float y, float ax, float ay, float bx, float by) {
    float vx = bx - ax, vy = by - ay;
    float t = fmaxf(0, fminf(1, ((x - ax) * vx + (y - ay) * vy) / (vx * vx + vy * vy)));
    float dx = x - ax - t * vx, dy = y - ay - t * vy;
    return sqrtf(dx * dx + dy * dy);
}

// How much of a pixel the picture covers, from 0 to 255, in a picture of `size` by `size`.
static inline uint8_t cowork_mark(size_t size, size_t px, size_t py) {
    int hits = 0;
    for (int i = 0; i < 16; i++) {
        float x = ((float)px + ((float)(i % 4) + 0.5f) / 4) * 18 / (float)size;
        float y = ((float)py + ((float)(i / 4) + 0.5f) / 4) * 18 / (float)size;
        float folder = fminf(cowork_box(x, y, 9, 9.75f, 15, 10.5f, 2.2f), cowork_box(x, y, 4.75f, 5.5f, 6.5f, 5, 1.6f));
        float prompt = fminf(cowork_line(x, y, 5.2f, 8, 7.2f, 10), cowork_line(x, y, 7.2f, 10, 5.2f, 12));
        prompt = fminf(prompt, cowork_line(x, y, 9.3f, 12, 12, 12));
        if ((folder <= 0 && folder >= -1.4f) || prompt <= 0.75f) hits++;
    }
    return (uint8_t)(hits * 255 / 16);
}

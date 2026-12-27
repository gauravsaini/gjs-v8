#include "cairo_bridge.h"

#include <cairo.h>

void* cairo_bridge_image_surface_create(int format, int width, int height) {
    return (void*)cairo_image_surface_create((cairo_format_t)format, width, height);
}

void cairo_bridge_surface_destroy(void* surface) {
    if (surface != NULL) {
        cairo_surface_destroy((cairo_surface_t*)surface);
    }
}

int cairo_bridge_surface_status(void* surface) {
    if (surface == NULL) {
        return (int)CAIRO_STATUS_NULL_POINTER;
    }
    return (int)cairo_surface_status((cairo_surface_t*)surface);
}

const char* cairo_bridge_status_to_string(int status) {
    return cairo_status_to_string((cairo_status_t)status);
}

int cairo_bridge_image_surface_get_width(void* surface) {
    if (surface == NULL) return 0;
    return cairo_image_surface_get_width((cairo_surface_t*)surface);
}

int cairo_bridge_image_surface_get_height(void* surface) {
    if (surface == NULL) return 0;
    return cairo_image_surface_get_height((cairo_surface_t*)surface);
}

int cairo_bridge_image_surface_get_stride(void* surface) {
    if (surface == NULL) return 0;
    return cairo_image_surface_get_stride((cairo_surface_t*)surface);
}

int cairo_bridge_image_surface_get_format(void* surface) {
    if (surface == NULL) return (int)CAIRO_FORMAT_INVALID;
    return (int)cairo_image_surface_get_format((cairo_surface_t*)surface);
}

void cairo_bridge_surface_flush(void* surface) {
    if (surface != NULL) {
        cairo_surface_flush((cairo_surface_t*)surface);
    }
}

void cairo_bridge_surface_finish(void* surface) {
    if (surface != NULL) {
        cairo_surface_finish((cairo_surface_t*)surface);
    }
}

int cairo_bridge_surface_write_to_png(void* surface, const char* filename) {
    if (surface == NULL || filename == NULL) {
        return (int)CAIRO_STATUS_NULL_POINTER;
    }
    return (int)cairo_surface_write_to_png((cairo_surface_t*)surface, filename);
}

bool cairo_bridge_image_surface_get_pixel_rgba(void* surface,
                                               int x,
                                               int y,
                                               uint8_t* out_r,
                                               uint8_t* out_g,
                                               uint8_t* out_b,
                                               uint8_t* out_a) {
    if (surface == NULL || out_r == NULL || out_g == NULL || out_b == NULL || out_a == NULL) {
        return false;
    }
    cairo_surface_t* surf = (cairo_surface_t*)surface;
    cairo_surface_flush(surf);

    int width = cairo_image_surface_get_width(surf);
    int height = cairo_image_surface_get_height(surf);
    if (x < 0 || y < 0 || x >= width || y >= height) {
        return false;
    }

    const unsigned char* data = cairo_image_surface_get_data(surf);
    if (data == NULL) {
        return false;
    }
    int stride = cairo_image_surface_get_stride(surf);
    cairo_format_t fmt = cairo_image_surface_get_format(surf);

    switch (fmt) {
        case CAIRO_FORMAT_ARGB32: {
            const uint32_t* row = (const uint32_t*)(data + (size_t)y * (size_t)stride);
            uint32_t px = row[x];
            *out_a = (uint8_t)((px >> 24) & 0xFFu);
            *out_r = (uint8_t)((px >> 16) & 0xFFu);
            *out_g = (uint8_t)((px >> 8) & 0xFFu);
            *out_b = (uint8_t)(px & 0xFFu);
            return true;
        }
        case CAIRO_FORMAT_RGB24: {
            const uint32_t* row = (const uint32_t*)(data + (size_t)y * (size_t)stride);
            uint32_t px = row[x];
            *out_a = 255u;
            *out_r = (uint8_t)((px >> 16) & 0xFFu);
            *out_g = (uint8_t)((px >> 8) & 0xFFu);
            *out_b = (uint8_t)(px & 0xFFu);
            return true;
        }
        case CAIRO_FORMAT_A8: {
            const uint8_t* row = (const uint8_t*)(data + (size_t)y * (size_t)stride);
            *out_r = 0u;
            *out_g = 0u;
            *out_b = 0u;
            *out_a = row[x];
            return true;
        }
        case CAIRO_FORMAT_A1: {
            const uint8_t* row = (const uint8_t*)(data + (size_t)y * (size_t)stride);
            uint8_t bit = (row[x / 8] >> (x % 8)) & 1u;
            *out_r = 0u;
            *out_g = 0u;
            *out_b = 0u;
            *out_a = bit ? 255u : 0u;
            return true;
        }
        case CAIRO_FORMAT_RGB16_565: {
            const uint16_t* row = (const uint16_t*)(data + (size_t)y * (size_t)stride);
            uint16_t px = row[x];
            uint8_t r5 = (uint8_t)((px >> 11) & 0x1Fu);
            uint8_t g6 = (uint8_t)((px >> 5) & 0x3Fu);
            uint8_t b5 = (uint8_t)(px & 0x1Fu);
            *out_r = (uint8_t)((r5 << 3) | (r5 >> 2));
            *out_g = (uint8_t)((g6 << 2) | (g6 >> 4));
            *out_b = (uint8_t)((b5 << 3) | (b5 >> 2));
            *out_a = 255u;
            return true;
        }
        case CAIRO_FORMAT_RGB30: {
            const uint32_t* row = (const uint32_t*)(data + (size_t)y * (size_t)stride);
            uint32_t px = row[x];
            *out_r = (uint8_t)((px >> 22) & 0xFFu);
            *out_g = (uint8_t)((px >> 12) & 0xFFu);
            *out_b = (uint8_t)((px >> 2) & 0xFFu);
            *out_a = 255u;
            return true;
        }
        default:
            return false;
    }
}

const uint8_t* cairo_bridge_image_surface_get_data(void* surface, size_t* out_len) {
    if (out_len != NULL) {
        *out_len = 0;
    }
    if (surface == NULL) {
        return NULL;
    }
    cairo_surface_t* surf = (cairo_surface_t*)surface;
    cairo_surface_flush(surf);
    const unsigned char* data = cairo_image_surface_get_data(surf);
    if (data == NULL) {
        return NULL;
    }
    int stride = cairo_image_surface_get_stride(surf);
    int height = cairo_image_surface_get_height(surf);
    if (stride < 0 || height < 0) {
        return NULL;
    }
    if (out_len != NULL) {
        *out_len = (size_t)stride * (size_t)height;
    }
    return (const uint8_t*)data;
}

void* cairo_bridge_create(void* surface) {
    if (surface == NULL) {
        return NULL;
    }
    return (void*)cairo_create((cairo_surface_t*)surface);
}

void cairo_bridge_destroy(void* cr) {
    if (cr != NULL) {
        cairo_destroy((cairo_t*)cr);
    }
}

int cairo_bridge_status(void* cr) {
    if (cr == NULL) {
        return (int)CAIRO_STATUS_NULL_POINTER;
    }
    return (int)cairo_status((cairo_t*)cr);
}

void cairo_bridge_set_source_rgb(void* cr, double r, double g, double b) {
    if (cr != NULL) cairo_set_source_rgb((cairo_t*)cr, r, g, b);
}

void cairo_bridge_set_source_rgba(void* cr, double r, double g, double b, double a) {
    if (cr != NULL) cairo_set_source_rgba((cairo_t*)cr, r, g, b, a);
}

void cairo_bridge_set_line_width(void* cr, double width) {
    if (cr != NULL) cairo_set_line_width((cairo_t*)cr, width);
}

void cairo_bridge_rectangle(void* cr, double x, double y, double w, double h) {
    if (cr != NULL) cairo_rectangle((cairo_t*)cr, x, y, w, h);
}

void cairo_bridge_arc(void* cr, double xc, double yc, double radius, double angle1, double angle2) {
    if (cr != NULL) cairo_arc((cairo_t*)cr, xc, yc, radius, angle1, angle2);
}

void cairo_bridge_move_to(void* cr, double x, double y) {
    if (cr != NULL) cairo_move_to((cairo_t*)cr, x, y);
}

void cairo_bridge_line_to(void* cr, double x, double y) {
    if (cr != NULL) cairo_line_to((cairo_t*)cr, x, y);
}

void cairo_bridge_close_path(void* cr) {
    if (cr != NULL) cairo_close_path((cairo_t*)cr);
}

void cairo_bridge_fill(void* cr) {
    if (cr != NULL) cairo_fill((cairo_t*)cr);
}

void cairo_bridge_fill_preserve(void* cr) {
    if (cr != NULL) cairo_fill_preserve((cairo_t*)cr);
}

void cairo_bridge_stroke(void* cr) {
    if (cr != NULL) cairo_stroke((cairo_t*)cr);
}

void cairo_bridge_stroke_preserve(void* cr) {
    if (cr != NULL) cairo_stroke_preserve((cairo_t*)cr);
}

void cairo_bridge_paint(void* cr) {
    if (cr != NULL) cairo_paint((cairo_t*)cr);
}

void cairo_bridge_save(void* cr) {
    if (cr != NULL) cairo_save((cairo_t*)cr);
}

void cairo_bridge_restore(void* cr) {
    if (cr != NULL) cairo_restore((cairo_t*)cr);
}

void cairo_bridge_translate(void* cr, double tx, double ty) {
    if (cr != NULL) cairo_translate((cairo_t*)cr, tx, ty);
}

void cairo_bridge_scale(void* cr, double sx, double sy) {
    if (cr != NULL) cairo_scale((cairo_t*)cr, sx, sy);
}

void cairo_bridge_rotate(void* cr, double angle) {
    if (cr != NULL) cairo_rotate((cairo_t*)cr, angle);
}

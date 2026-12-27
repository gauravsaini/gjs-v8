#ifndef GJS_CAIRO_BRIDGE_H
#define GJS_CAIRO_BRIDGE_H

#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>

#ifdef __cplusplus
extern "C" {
#endif

/* Surface lifecycle & queries */
void* cairo_bridge_image_surface_create(int format, int width, int height);
void cairo_bridge_surface_destroy(void* surface);
int cairo_bridge_surface_status(void* surface);
const char* cairo_bridge_status_to_string(int status);

int cairo_bridge_image_surface_get_width(void* surface);
int cairo_bridge_image_surface_get_height(void* surface);
int cairo_bridge_image_surface_get_stride(void* surface);
int cairo_bridge_image_surface_get_format(void* surface);

void cairo_bridge_surface_flush(void* surface);
void cairo_bridge_surface_finish(void* surface);
int cairo_bridge_surface_write_to_png(void* surface, const char* filename);

bool cairo_bridge_image_surface_get_pixel_rgba(void* surface,
                                               int x,
                                               int y,
                                               uint8_t* out_r,
                                               uint8_t* out_g,
                                               uint8_t* out_b,
                                               uint8_t* out_a);
const uint8_t* cairo_bridge_image_surface_get_data(void* surface, size_t* out_len);

/* Drawing context lifecycle & operations */
void* cairo_bridge_create(void* surface);
void cairo_bridge_destroy(void* cr);
int cairo_bridge_status(void* cr);

void cairo_bridge_set_source_rgb(void* cr, double r, double g, double b);
void cairo_bridge_set_source_rgba(void* cr, double r, double g, double b, double a);
void cairo_bridge_set_line_width(void* cr, double width);
void cairo_bridge_rectangle(void* cr, double x, double y, double w, double h);
void cairo_bridge_arc(void* cr, double xc, double yc, double radius, double angle1, double angle2);
void cairo_bridge_move_to(void* cr, double x, double y);
void cairo_bridge_line_to(void* cr, double x, double y);
void cairo_bridge_close_path(void* cr);
void cairo_bridge_fill(void* cr);
void cairo_bridge_fill_preserve(void* cr);
void cairo_bridge_stroke(void* cr);
void cairo_bridge_stroke_preserve(void* cr);
void cairo_bridge_paint(void* cr);
void cairo_bridge_save(void* cr);
void cairo_bridge_restore(void* cr);
void cairo_bridge_translate(void* cr, double tx, double ty);
void cairo_bridge_scale(void* cr, double sx, double sy);
void cairo_bridge_rotate(void* cr, double angle);

#ifdef __cplusplus
}
#endif

#endif /* GJS_CAIRO_BRIDGE_H */

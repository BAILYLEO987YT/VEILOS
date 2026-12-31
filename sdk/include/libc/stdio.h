/* stdio.h for native VEILOS apps (sdk/lib/veil_libc.c).
 *
 * printf goes to the app's terminal window, or with `console = false` in
 * veil.toml to the kernel log (DMESG NATIVE in VEILOS's terminal).
 * There is no stdin: a window app reads events, and a console app gets no
 * input yet.
 * Files need files.read or files.write in veil.toml, in the app's own folder
 * too. A relative path is in the app's folder. */
#ifndef VEIL_LIBC_STDIO_H
#define VEIL_LIBC_STDIO_H
#include <stddef.h>
#include <stdarg.h>
#ifdef __cplusplus
extern "C" {
#endif
#define EOF (-1)
#define SEEK_SET 0
#define SEEK_CUR 1
#define SEEK_END 2
#define BUFSIZ 4096
typedef struct VeilFile FILE;
extern FILE *const veil_stdout;
#define stdout veil_stdout
#define stderr veil_stdout
/* %d %i %u %x %X %o %c %s %p %f %e %g %%, with flags, width, precision and
 * h, hh, l, ll, z, t. No %n and no wide characters. */
int printf(const char *format, ...) __attribute__((format(printf, 1, 2)));
int fprintf(FILE *f, const char *format, ...) __attribute__((format(printf, 2, 3)));
int snprintf(char *to, size_t size, const char *format, ...) __attribute__((format(printf, 3, 4)));
int vsnprintf(char *to, size_t size, const char *format, va_list args);
int vprintf(const char *format, va_list args);
int vfprintf(FILE *f, const char *format, va_list args);
int sprintf(char *to, const char *format, ...) __attribute__((format(printf, 2, 3)));
int puts(const char *s);
int putchar(int c);
int fputs(const char *s, FILE *f);
int fputc(int c, FILE *f);
/* "r", "w", "a", "r+", "w+", "a+", with or without "b" (it changes nothing).
 * 0 if it can't be opened: veil_last_error() is the VEIL_* status. */
FILE *fopen(const char *path, const char *mode);
int fclose(FILE *f);
size_t fread(void *to, size_t size, size_t count, FILE *f);
size_t fwrite(const void *from, size_t size, size_t count, FILE *f);
int fgetc(FILE *f);
char *fgets(char *to, int size, FILE *f);
int fseek(FILE *f, long long offset, int from);
long long ftell(FILE *f);
void rewind(FILE *f);
int feof(FILE *f);
int ferror(FILE *f);
/* What was written goes to the file at once: this has the disk keep it. */
int fflush(FILE *f);
/* The status of the last file call that failed (veil.h's VEIL_* numbers). */
long long veil_last_error(void);
#ifdef __cplusplus
}
#endif
#endif

/* assert.h for native VEILOS apps: prints and ends the app. */
#include <stdlib.h>
#ifdef __cplusplus
extern "C" {
#endif
void veil_assert_failed(const char *what, const char *file, int line);
#ifdef __cplusplus
}
#endif
#undef assert
#ifdef NDEBUG
#define assert(x) ((void)0)
#else
#define assert(x) ((x) ? (void)0 : veil_assert_failed(#x, __FILE__, __LINE__))
#endif

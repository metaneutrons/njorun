#include "njorun_d1001.h"
int recovery_http_open(const char *url);
int recovery_http_read(unsigned char *data, size_t capacity);
void recovery_http_close(void);

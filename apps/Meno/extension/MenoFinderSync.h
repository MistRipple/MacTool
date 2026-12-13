#pragma once

#include <stddef.h>

#ifdef __cplusplus
extern "C" {
#endif

char *meno_ext_menu_config_json(void);
char *meno_ext_create_file(const char *dir_utf8, const char *type_id_utf8, char **out_err_utf8);
void meno_ext_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

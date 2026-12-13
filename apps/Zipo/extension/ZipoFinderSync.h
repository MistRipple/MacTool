#ifndef ZIPO_FINDER_SYNC_H
#define ZIPO_FINDER_SYNC_H

#ifdef __cplusplus
extern "C" {
#endif

char *zipo_ext_menu_config_json(void);
int zipo_ext_is_archive_path(const char *path_utf8);
char *zipo_ext_enqueue_action(
    const char *action_utf8,
    const char *paths_json_utf8,
    const char *target_dir_utf8,
    char **out_err_utf8
);
void zipo_ext_free_string(char *ptr);

#ifdef __cplusplus
}
#endif

#endif

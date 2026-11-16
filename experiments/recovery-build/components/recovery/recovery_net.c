// SPDX-License-Identifier: GPL-3.0-or-later
#include "esp_http_client.h"
#include "esp_crt_bundle.h"
#include <string.h>
#include <strings.h>
static char redirect_url[2048];
static esp_err_t headers(esp_http_client_event_t *event) {
    if (event->event_id == HTTP_EVENT_ON_HEADER && !strcasecmp(event->header_key, "Location")) {
        size_t n = strlen(event->header_value);
        if (n >= sizeof(redirect_url)) return ESP_FAIL;
        memcpy(redirect_url, event->header_value, n + 1);
    }
    return ESP_OK;
}
static esp_http_client_handle_t client;
void recovery_http_close(void) {
    if (client) { esp_http_client_close(client); esp_http_client_cleanup(client); client = NULL; }
}
int recovery_http_open(const char *url) {
    recovery_http_close();
    if (!url || strncmp(url, "https://", 8)) return -1;
    const esp_http_client_config_t config = {
        .url = url, .timeout_ms = 20000, .crt_bundle_attach = esp_crt_bundle_attach,
        .event_handler = headers,
        .user_agent = "Njorun-Recovery-Probe/0.1", .buffer_size = 2048,
    };
    client = esp_http_client_init(&config);
    if (!client) return -1;
    for (unsigned redirect = 0; redirect <= 5; ++redirect) {
        redirect_url[0] = 0;
        if (esp_http_client_open(client, 0) != ESP_OK) break;
        if (esp_http_client_fetch_headers(client) < 0) break;
        int status = esp_http_client_get_status_code(client);
        if (status == 200) return 0;
        if (status != 301 && status != 302 && status != 303 && status != 307 && status != 308) break;
        if (strncmp(redirect_url, "https://", 8)) break;
        if (esp_http_client_set_redirection(client) != ESP_OK) break;
        esp_http_client_close(client);
    }
    recovery_http_close();
    return -1;
}
int recovery_http_read(unsigned char *data, size_t capacity) {
    if (!client || capacity > 4096) return -1;
    int n = esp_http_client_read(client, (char *)data, capacity);
    if (n == 0 && !esp_http_client_is_complete_data_received(client)) return -1;
    return n;
}

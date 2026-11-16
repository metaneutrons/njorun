configure_file("${CMAKE_CURRENT_LIST_DIR}/../../partitions.recovery.csv" "${PROJECT_DIR}/partitions.recovery.csv" COPYONLY)
idf_component_register(
    SRCS "../../../p4-build/components/njorun_d1001/njorun_d1001.c" "recovery_net.c"
    INCLUDE_DIRS "../../../p4-build/components/njorun_d1001/include" "."
    LDFRAGMENTS "../../../p4-build/components/njorun_d1001/linker.lf"
    REQUIRES
        app_update
        driver
        esp_driver_gpio
        esp_driver_i2c
        esp_driver_i2s
        esp_driver_ledc
        esp_driver_usb_serial_jtag
        esp_eth
        esp_event
        esp_hw_support
        esp_http_client
        esp_lcd_touch_gsl3670
        esp_lcd
        esp_mm
        esp_netif
        esp_partition
        esp_timer
        esp_video
        esp_wifi
        lwip
        espressif__esp_websocket_client
        espressif__esp_codec_dev
        espressif__esp_io_expander
        espressif__mdns
        joltwallet__littlefs
        mbedtls
        nvs_flash
        waveshare__esp_lcd_jd9365_8
)

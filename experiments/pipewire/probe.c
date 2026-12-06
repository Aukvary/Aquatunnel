#include <stdio.h>
#include <string.h>
#include <pipewire/pipewire.h>
#include <pipewire/filter.h>

struct ports {
    void *mic, *left, *right, *source, *out_left, *out_right;
};

/* PipeWire owns the port handles and the buffers. The callback uses each
 * buffer only for this cycle. Port handles stay fixed while the loop runs. */
static void process(void *data, struct spa_io_position *position)
{
    const struct ports *ports = data;
    const uint32_t frames = position->clock.duration;
    float *mic = pw_filter_get_dsp_buffer(ports->mic, frames);
    float *left = pw_filter_get_dsp_buffer(ports->left, frames);
    float *right = pw_filter_get_dsp_buffer(ports->right, frames);
    float *source = pw_filter_get_dsp_buffer(ports->source, frames);
    float *out_left = pw_filter_get_dsp_buffer(ports->out_left, frames);
    float *out_right = pw_filter_get_dsp_buffer(ports->out_right, frames);

    for (uint32_t i = 0; i < frames; ++i) {
        const float capture = mic ? mic[i] : 0.0f;
        if (source)
            source[i] = capture;
        if (out_left)
            out_left[i] = (left ? left[i] : 0.0f) + capture;
        if (out_right)
            out_right[i] = (right ? right[i] : 0.0f) + capture;
    }
}

static void *add_port(struct pw_filter *filter, enum pw_direction direction,
                      const char *name)
{
    return pw_filter_add_port(filter, direction, PW_FILTER_PORT_FLAG_MAP_BUFFERS,
        1, pw_properties_new(PW_KEY_FORMAT_DSP, "32 bit float mono audio",
                             PW_KEY_PORT_NAME, name, NULL), NULL, 0);
}

int main(void)
{
    static const struct pw_filter_events events = {
        PW_VERSION_FILTER_EVENTS,
        .process = process,
    };
    struct ports ports = {0};
    pw_init(NULL, NULL);
    struct pw_main_loop *loop = pw_main_loop_new(NULL);
    if (!loop)
        return 1;
    struct pw_filter *filter = pw_filter_new_simple(pw_main_loop_get_loop(loop),
        "Stage 1 probe",
        pw_properties_new(PW_KEY_NODE_NAME, "aq-probe",
                          PW_KEY_MEDIA_CLASS, "Audio/Filter", NULL),
        &events, &ports);
    if (!filter) {
        pw_main_loop_destroy(loop);
        return 1;
    }

    ports.mic = add_port(filter, PW_DIRECTION_INPUT, "mic");
    ports.left = add_port(filter, PW_DIRECTION_INPUT, "left");
    ports.right = add_port(filter, PW_DIRECTION_INPUT, "right");
    ports.source = add_port(filter, PW_DIRECTION_OUTPUT, "source");
    ports.out_left = add_port(filter, PW_DIRECTION_OUTPUT, "out-left");
    ports.out_right = add_port(filter, PW_DIRECTION_OUTPUT, "out-right");

    int result = 1;
    if (ports.mic && ports.left && ports.right && ports.source &&
        ports.out_left && ports.out_right &&
        pw_filter_connect(filter, PW_FILTER_FLAG_RT_PROCESS, NULL, 0) >= 0)
        result = pw_main_loop_run(loop) < 0;
    pw_filter_destroy(filter);
    pw_main_loop_destroy(loop);
    pw_deinit();
    return result;
}

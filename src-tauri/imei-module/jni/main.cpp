// Laiyu IMEI Zygisk module (API v4, Magisk 26+).
//
// Loads hook.dex (com.laiyu.imei.ImeiHook) into selected processes
// after specialization. The Java side wraps the telephony binder
// services so Settings / privileged apps see each phone's own custom
// IMEI (persist.radio.imei) instead of the emulator modem's hardcoded
// value. See ../README.md for the design and scope rationale.
//
// Scope: only processes that plausibly read the IMEI are injected
// (Settings, phone, SystemUI, dialer/telecom, telephony providers,
// shell, and any system-uid process), plus every process when
// persist.laiyu.imei.scope=all. Denylisted processes are never
// touched. Everything else dlcloses the module library.

#include <android/log.h>
#include <fcntl.h>
#include <jni.h>
#include <string>
#include <sys/stat.h>
#include <sys/system_properties.h>
#include <unistd.h>
#include <vector>

#include "zygisk.hpp"

#define LOG_TAG "LaiyuImei"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, LOG_TAG, __VA_ARGS__)

namespace {

std::string g_process_name;
bool g_target = false;
zygisk::Api *g_api = nullptr;
// Kept alive for the life of the process: InMemoryDexClassLoader
// references the buffer.
std::vector<char> g_dex;

std::string get_prop(const char *key) {
    char buf[PROP_VALUE_MAX] = {0};
    int len = __system_property_get(key, buf);
    return len > 0 ? std::string(buf, len) : std::string();
}

bool starts_with(const std::string &s, const char *prefix) {
    size_t n = strlen(prefix);
    return s.size() >= n && s.compare(0, n, prefix) == 0;
}

bool is_target_process(const std::string &name, int uid) {
    if (get_prop("persist.laiyu.imei.scope") == "all") {
        return true;
    }
    if (uid >= 0 && uid < 10000) {
        return true; // system processes (Settings=1000, phone=1001, ...)
    }
    static const char *kPrefixes[] = {
        "com.android.settings",
        "com.android.phone",
        "com.android.systemui",
        "com.android.dialer",
        "com.google.android.dialer",
        "com.android.telecom",
        "com.android.server.telecom",
        "com.android.providers.telephony",
        "com.android.shell",
        "com.android.cellbroadcastreceiver",
        "com.android.mms",
        "com.google.android.apps.messaging",
    };
    for (const char *p : kPrefixes) {
        if (starts_with(name, p)) {
            return true;
        }
    }
    return false;
}

std::string jstring_to_string(JNIEnv *env, jstring s) {
    if (s == nullptr) return "";
    const char *chars = env->GetStringUTFChars(s, nullptr);
    if (chars == nullptr) return "";
    std::string out(chars);
    env->ReleaseStringUTFChars(s, chars);
    return out;
}

bool read_module_file(zygisk::Api *api, const char *name,
                      std::vector<char> *out) {
    int dir_fd = api->getModuleDir();
    if (dir_fd < 0) {
        LOGI("getModuleDir failed");
        return false;
    }
    int fd = openat(dir_fd, name, O_RDONLY | O_CLOEXEC);
    close(dir_fd);
    if (fd < 0) {
        LOGI("open %s failed", name);
        return false;
    }
    char buf[16384];
    ssize_t n;
    while ((n = read(fd, buf, sizeof(buf))) > 0) {
        out->insert(out->end(), buf, buf + n);
    }
    close(fd);
    return n == 0 && !out->empty();
}

// Ask the root companion to append a line to the module log file.
// Only for the processes that matter, to keep the log readable.
void companion_log(zygisk::Api *api, const std::string &line) {
    int fd = api->connectCompanion();
    if (fd < 0) return;
    ssize_t ignored = write(fd, line.data(), line.size());
    (void)ignored;
    close(fd);
}

jstring native_get_prop(JNIEnv *env, jclass, jstring key) {
    std::string k = jstring_to_string(env, key);
    std::string v = get_prop(k.c_str());
    return env->NewStringUTF(v.c_str());
}

bool is_important_process() {
    return g_process_name == "com.android.phone" ||
           g_process_name == "com.android.settings" ||
           g_process_name == "com.android.systemui";
}

void native_log(JNIEnv *env, jclass, jstring message) {
    std::string m = jstring_to_string(env, message);
    LOGI("%s", m.c_str());
    // beta.140: hook install/rewrite events must land in imei.log via
    // the companion, not only logcat — silent fail-open made the
    // beta.139 failure invisible in LaiyuPhone's status view. Java
    // log lines are already rate-limited (install, republish,
    // codeMap, first rewrite/pass-through).
    if (g_api != nullptr && is_important_process()) {
        companion_log(g_api, m + "\n");
    }
}

bool load_hook_dex(JNIEnv *env) {
    jclass loader_cls = env->FindClass("dalvik/system/InMemoryDexClassLoader");
    if (loader_cls == nullptr) {
        env->ExceptionClear();
        LOGI("InMemoryDexClassLoader not found");
        return false;
    }
    jmethodID loader_ctor = env->GetMethodID(
        loader_cls, "<init>",
        "(Ljava/nio/ByteBuffer;Ljava/lang/ClassLoader;)V");
    jobject buffer = env->NewDirectByteBuffer(g_dex.data(), g_dex.size());
    jobject loader = env->NewObject(loader_cls, loader_ctor, buffer, nullptr);
    if (loader == nullptr) {
        env->ExceptionClear();
        LOGI("dex classloader creation failed");
        return false;
    }
    jclass class_loader_cls = env->FindClass("java/lang/ClassLoader");
    jmethodID load_class = env->GetMethodID(
        class_loader_cls, "loadClass", "(Ljava/lang/String;)Ljava/lang/Class;");
    jstring class_name = env->NewStringUTF("com.laiyu.imei.ImeiHook");
    auto hook_cls = (jclass)env->CallObjectMethod(loader, load_class, class_name);
    if (hook_cls == nullptr) {
        env->ExceptionClear();
        LOGI("ImeiHook class load failed");
        return false;
    }
    JNINativeMethod methods[] = {
        {"nativeGetProp", "(Ljava/lang/String;)Ljava/lang/String;",
         (void *)native_get_prop},
        {"nativeLog", "(Ljava/lang/String;)V", (void *)native_log},
    };
    if (env->RegisterNatives(hook_cls, methods, 2) != 0) {
        env->ExceptionClear();
        LOGI("RegisterNatives failed");
        return false;
    }
    jmethodID init = env->GetStaticMethodID(
        hook_cls, "init", "(Ljava/lang/String;)V");
    if (init == nullptr) {
        env->ExceptionClear();
        LOGI("ImeiHook.init not found");
        return false;
    }
    jstring proc = env->NewStringUTF(g_process_name.c_str());
    env->CallStaticVoidMethod(hook_cls, init, proc);
    if (env->ExceptionCheck()) {
        env->ExceptionClear();
        LOGI("ImeiHook.init threw");
        return false;
    }
    return true;
}

class LaiyuImeiModule : public zygisk::ModuleBase {
public:
    void onLoad(zygisk::Api *api, JNIEnv *env) override {
        api_ = api;
        g_api = api;
        env_ = env;
    }

    void preAppSpecialize(zygisk::AppSpecializeArgs *args) override {
        g_process_name = jstring_to_string(env_, args->nice_name);
        int uid = args->uid;
        if (api_->getFlags() & zygisk::PROCESS_ON_DENYLIST) {
            LOGI("skip denylisted %s", g_process_name.c_str());
            if (is_important_process()) {
                companion_log(api_, "skip denylisted " + g_process_name + "\n");
            }
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        if (args->is_child_zygote != nullptr && *args->is_child_zygote) {
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        g_target = is_target_process(g_process_name, uid);
        if (!g_target) {
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        if (!read_module_file(api_, "hook.dex", &g_dex)) {
            LOGI("hook.dex unreadable in %s", g_process_name.c_str());
            g_target = false;
            api_->setOption(zygisk::DLCLOSE_MODULE_LIBRARY);
            return;
        }
        if (is_important_process()) {
            companion_log(api_, "inject " + g_process_name +
                                    " uid=" + std::to_string(uid) + "\n");
        }
    }

    void postAppSpecialize(const zygisk::AppSpecializeArgs *) override {
        if (!g_target) return;
        bool ok = load_hook_dex(env_);
        if (!ok) {
            LOGI("hook load failed in %s", g_process_name.c_str());
        }
        if (is_important_process()) {
            companion_log(api_, std::string("dex load ") +
                                    (ok ? "ok" : "FAILED") + " in " +
                                    g_process_name + "\n");
        }
    }

private:
    zygisk::Api *api_ = nullptr;
    JNIEnv *env_ = nullptr;
};

// Root companion: appends injection events to the module log file so
// LaiyuPhone's status view (and the user, via adb) can confirm the
// module actually loaded into Settings/phone after a reboot.
void companion_handler(int client) {
    char buf[4096];
    ssize_t n = 0;
    while (n < (ssize_t)sizeof(buf) - 1) {
        ssize_t r = read(client, buf + n, sizeof(buf) - 1 - n);
        if (r <= 0) break;
        n += r;
    }
    if (n <= 0) return;
    buf[n] = '\0';
    const char *path = "/data/adb/modules/laiyu_imei/imei.log";
    struct stat st;
    if (stat(path, &st) == 0 && st.st_size > 256 * 1024) {
        truncate(path, 0); // keep the log bounded
    }
    int fd = open(path, O_WRONLY | O_CREAT | O_APPEND, 0644);
    if (fd < 0) return;
    char stamp[64];
    time_t now = time(nullptr);
    struct tm tmv;
    localtime_r(&now, &tmv);
    int len = strftime(stamp, sizeof(stamp), "%Y-%m-%d %H:%M:%S ", &tmv);
    if (len > 0) {
        ssize_t ignored = write(fd, stamp, len);
        (void)ignored;
    }
    ssize_t ignored = write(fd, buf, n);
    (void)ignored;
    close(fd);
}

} // namespace

REGISTER_ZYGISK_MODULE(LaiyuImeiModule)
REGISTER_ZYGISK_COMPANION(companion_handler)

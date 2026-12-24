package cc.zhuwenq.deskmesh;

// A non-daemon Shizuku UserService. No raw command, path, or arbitrary property API.
interface ITvMaintenance {
    void destroy() = 16777114;
    String audioDevice() = 1;
    boolean stopApp(String packageName) = 2;
}

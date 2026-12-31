// Android 9 adapter for an already provisioned Station Max. Runs under the
// existing service identity. All configuration goes through WifiManager.
// Standard input is a private pipe. Never print passwords or scan exceptions.
import java.io.*;
import java.net.*;
import java.nio.charset.StandardCharsets;
import java.util.*;
import java.util.concurrent.FutureTask;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.TimeoutException;

public final class MaxWifi {
    private static final String AP = "YaJarvis-Setup";
    private static final BufferedReader input = new BufferedReader(
        new InputStreamReader(System.in, StandardCharsets.UTF_8));
    private static Object wifi;
    private static Class<?> config;
    private static boolean owned;
    private static int original = -1;

    private static Object call(Object o, String name, Object... args) throws Exception {
        Class<?>[] types = new Class<?>[args.length];
        for (int i = 0; i < args.length; i++) {
            Object arg = args[i];
            types[i] = arg instanceof Integer ? int.class :
                arg instanceof Boolean ? boolean.class : arg.getClass();
        }
        return o.getClass().getMethod(name, types).invoke(o, args);
    }

    private static Object field(Object o, String name) throws Exception {
        return o.getClass().getField(name).get(o);
    }

    private static void init() throws Exception {
        Class<?> loop = Class.forName("android.os.Looper");
        if (loop.getMethod("myLooper").invoke(null) == null)
            loop.getMethod("prepareMainLooper").invoke(null);
        Object thread = Class.forName("android.app.ActivityThread").getMethod("systemMain").invoke(null);
        Object context = call(thread, "getSystemContext");
        wifi = Class.forName("android.content.Context").getMethod("getSystemService", String.class)
            .invoke(context, "wifi");
        config = Class.forName("android.net.wifi.WifiConfiguration");
        for (String m : new String[]{"stopSoftAp","getWifiApState","getConnectionInfo","getConfiguredNetworks"})
            wifi.getClass().getMethod(m);
        wifi.getClass().getMethod("startSoftAp", config);
        wifi.getClass().getMethod("addNetwork", config);
        wifi.getClass().getMethod("enableNetwork", int.class, boolean.class);
    }

    private static Object network(String ssid, String password, boolean ap, boolean hidden) throws Exception {
        Object c = config.getConstructor().newInstance();
        config.getField("SSID").set(c, ap ? ssid : "\"" + ssid + "\"");
        config.getField("hiddenSSID").setBoolean(c, hidden);
        BitSet keys = (BitSet)field(c, "allowedKeyManagement");
        keys.clear();
        // The setup AP is always open. Only a destination network may need a PSK.
        boolean secured = !ap && !password.isEmpty();
        keys.set(secured ? 1 : 0); // WifiConfiguration.KeyMgmt: WPA_PSK / NONE
        if (secured) config.getField("preSharedKey").set(c, "\"" + password + "\"");
        return c;
    }

    private static void scan() {
        try {
            call(wifi, "startScan");
            Thread.sleep(1700);
            for (Object r : (List<?>)call(wifi, "getScanResults")) {
                String name = (String)field(r, "SSID");
                if (name == null || name.isEmpty() || name.matches("(?s).*\\p{Cntrl}.*")) continue;
                String caps = (String)field(r, "capabilities");
                boolean secure = caps.matches(".*(WEP|WPA|PSK|SAE|EAP|RSN).*");
                System.out.println("NET\t" + field(r, "level") + "\t" + field(r, "frequency")
                    + "\t" + (secure ? 1 : 0) + "\t" + name);
            }
        } catch (Exception ignored) { /* Manual SSID entry remains available. */ }
    }

    private static boolean waitState(String method, int state, int attempts) throws Exception {
        for (int i=0; i<attempts; i++) {
            if ((Integer)call(wifi, method) == state) return true;
            Thread.sleep(250);
        }
        return false;
    }

    private static void stopAp() throws Exception {
        if (!owned) return;
        int state = (Integer)call(wifi, "getWifiApState");
        if (state == 12 || state == 13) call(wifi, "stopSoftAp");
        if (state != 14 && !waitState("getWifiApState", 11, 48)) throw new IOException();
        owned = false;
        if (!waitState("getWifiState", 3, 24)) {
            if (!(Boolean)call(wifi, "setWifiEnabled", true) || !waitState("getWifiState", 3, 48))
                throw new IOException();
        }
    }

    private static boolean select(int id) throws Exception {
        if (!(Boolean)call(wifi, "enableNetwork", id, true)) return false;
        call(wifi, "reconnect");
        for (int i=0; i<60; i++) {
            Thread.sleep(500);
            Object info = call(wifi, "getConnectionInfo");
            int ip = (Integer)call(info, "getIpAddress");
            if ((Integer)call(info, "getNetworkId") == id && ip != 0 && (ip & 65535) != 0xfea9) {
                System.out.println("OK " + (ip & 255) + "." + ((ip >>> 8) & 255) + "."
                    + ((ip >>> 16) & 255) + "." + (ip >>> 24));
                return true;
            }
        }
        return false;
    }

    static boolean join(String ssid, String password, boolean hidden) throws Exception {
        // Never overwrite a saved password or delete a pre-existing network.
        List<?> known = (List<?>)call(wifi, "getConfiguredNetworks");
        if (known == null) return false;
        Set<Integer> ids = new HashSet<>();
        for (Object c : known) {
            int id = (Integer)field(c, "networkId");
            ids.add(id);
            if (("\"" + ssid + "\"").equals(field(c,"SSID"))) return select(id);
        }
        int id = (Integer)call(wifi, "addNetwork", network(ssid, password, false, hidden));
        if (id < 0) return false;
        boolean connected = false;
        try {
            connected = select(id);
            return connected;
        } finally {
            if (!connected && id != original && !ids.contains(id)) call(wifi, "removeNetwork", id);
        }
    }

    private static String awaitCommand() throws Exception {
        // Keep cleanup on the session thread even if Android shuts down the AP.
        FutureTask<String> command = new FutureTask<>(() -> input.readLine());
        Thread reader = new Thread(command);
        reader.setDaemon(true);
        reader.start();
        for (;;) {
            try {
                return command.get(1, TimeUnit.SECONDS);
            } catch (TimeoutException pending) {
                if ((Integer)call(wifi, "getWifiApState") != 13) {
                    System.out.println("LOST");
                    System.out.flush();
                    return null;
                }
            }
        }
    }

    private static void session() throws Exception {
        if ((Integer)call(wifi, "getWifiApState") != 11 || (Integer)call(wifi,"getWifiState") != 3)
            throw new IOException();
        original = (Integer)call(call(wifi,"getConnectionInfo"),"getNetworkId");
        if (!"OPEN".equals(input.readLine())) throw new IOException();
        scan();
        Object ap = network(AP, "", true, false);
        boolean success = false;
        try {
            owned = (Boolean)call(wifi, "startSoftAp", ap);
            if (!owned) return;
            if (!waitState("getWifiApState", 13, 64)) throw new IOException();
            // The Android framework may already supply DHCP on 192.168.43.1.
            Thread.sleep(2000);
            System.out.println("READY");
            System.out.flush();
            String op = awaitCommand();
            if (!"JOIN".equals(op) && !"HIDDEN".equals(op)) return;
            String name = input.readLine(), password = input.readLine();
            if (name == null || password == null) return;
            stopAp();
            success = join(name, password, "HIDDEN".equals(op));
        } finally {
            stopAp();
            if (!success && original >= 0) {
                call(wifi, "enableNetwork", original, true);
                call(wifi, "reconnect");
            }
        }
    }

    public static void main(String[] args) {
        try {
            init();
            if (args.length == 1 && "probe".equals(args[0])) {
                System.out.println("API " + call(wifi,"getWifiState") + " " + call(wifi,"getWifiApState"));
            } else {
                session();
            }
        } catch (Throwable ignored) {
            System.out.println("FAIL");
        }
        System.out.flush();
        System.exit(0);
    }
}

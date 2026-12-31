// Host-side test. Compile with android/wifi/MaxWifi.java and run with java -ea MaxWifiTest.
import java.io.PipedInputStream;
import java.io.PipedOutputStream;
import java.lang.reflect.Field;
import java.lang.reflect.Method;
import java.nio.charset.StandardCharsets;
import java.util.BitSet;
import java.util.Collections;
import java.util.List;

public final class MaxWifiTest {
    public static final class Config {
        public String SSID, preSharedKey;
        public boolean hiddenSSID;
        public BitSet allowedKeyManagement = new BitSet();
    }

    public static final class Wifi {
        boolean lost;
        int state = 11, checks, selected = -1;
        Config ap, destination;
        public int getWifiState() { return 3; }
        public Wifi getConnectionInfo() { return this; }
        public int getNetworkId() { return selected < 0 ? 7 : selected; }
        public int getIpAddress() { return 0x0200000a; }
        public int getWifiApState() {
            if (state == 13 && lost && checks++ > 0) state = 11;
            return state;
        }
        public boolean startSoftAp(Config config) { ap = config; state = 13; return true; }
        public boolean stopSoftAp() { state = 11; return true; }
        public List<Config> getConfiguredNetworks() { return Collections.emptyList(); }
        public int addNetwork(Config config) { destination = config; return 8; }
        public boolean enableNetwork(int id, boolean exclusive) { selected = id; return true; }
        public void reconnect() {}
    }

    private static void set(String name, Object value) throws Exception {
        Field field = MaxWifi.class.getDeclaredField(name);
        field.setAccessible(true);
        field.set(null, value);
    }

    public static void main(String[] args) throws Exception {
        PipedOutputStream commands = new PipedOutputStream();
        System.setIn(new PipedInputStream(commands));
        set("config", Config.class);
        Method session = MaxWifi.class.getDeclaredMethod("session");
        session.setAccessible(true);
        // Keep the pipe open in the last case to simulate loss while waiting for input.
        for (String op : new String[]{"CANCEL\n", "JOIN\nHome\nexample1\n", ""}) {
            Wifi wifi = new Wifi();
            wifi.lost = op.isEmpty();
            set("wifi", wifi);
            commands.write(("OPEN\n" + op).getBytes(StandardCharsets.UTF_8));
            commands.flush();
            session.invoke(null);
            assert wifi.ap.SSID.equals("YaJarvis-Setup");
            assert wifi.ap.preSharedKey == null;
            assert wifi.ap.allowedKeyManagement.equals(BitSet.valueOf(new long[]{1}));
            assert wifi.state == 11;
            if (op.startsWith("JOIN")) {
                assert wifi.selected == 8;
                assert wifi.destination.allowedKeyManagement.equals(BitSet.valueOf(new long[]{2}));
                assert "\"example1\"".equals(wifi.destination.preSharedKey);
            } else {
                assert wifi.selected == 7;
            }
        }
        commands.close();
        System.out.println("MaxWifi OK");
    }
}

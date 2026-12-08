package org.rynthv.mobile;

import android.app.Activity;
import android.app.NativeActivity;
import android.content.Intent;
import android.os.Bundle;
import android.widget.*;
import java.io.*;
import java.nio.file.Files;
import java.nio.charset.StandardCharsets;

public final class Launcher extends Activity {
    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        LinearLayout layout = new LinearLayout(this);
        layout.setOrientation(LinearLayout.VERTICAL);
        int padding = Math.round(20 * getResources().getDisplayMetrics().density);
        layout.setPadding(padding, padding, padding, padding);
        ScrollView scroll = new ScrollView(this);
        scroll.addView(layout);
        setContentView(scroll);
        TextView title = new TextView(this);
        title.setText("RynthV · 图形后端");
        title.setTextSize(24);
        layout.addView(title);
        File file = new File(getFilesDir(), "graphics");
        String selected = "auto";
        try { selected = new String(Files.readAllBytes(file.toPath()), StandardCharsets.UTF_8); }
        catch (IOException ignored) { }
        RadioGroup group = new RadioGroup(this);
        group.setOrientation(RadioGroup.HORIZONTAL);
        layout.addView(group);
        String[] labels = {"自动", "Vulkan", "OpenGL ES"};
        String[] values = {"auto", "vulkan", "gles"};
        for (int i = 0; i < values.length; i++) {
            RadioButton button = new RadioButton(this);
            button.setText(labels[i]);
            button.setId(i + 1);
            group.addView(button);
            if (selected.equals(values[i])) group.check(i + 1);
        }
        Button start = new Button(this);
        start.setText("进入编辑器");
        layout.addView(start);
        start.setOnClickListener(v -> {
            int index = Math.max(0, group.getCheckedRadioButtonId() - 1);
            try { Files.write(file.toPath(), values[index].getBytes(StandardCharsets.UTF_8)); }
            catch (IOException e) { Toast.makeText(this, e.toString(), Toast.LENGTH_LONG).show(); return; }
            start.setEnabled(false);
            start.setText("正在准备编辑器…");
            new Thread(() -> {
                try {
                    StarterContent.install(getAssets(), getFilesDir());
                    runOnUiThread(() -> {
                        if (!isDestroyed() && !isFinishing()) {
                            start.setEnabled(true);
                            start.setText("进入编辑器");
                            startActivity(new Intent(this, NativeActivity.class));
                        }
                    });
                } catch (IOException e) {
                    runOnUiThread(() -> {
                        start.setEnabled(true);
                        start.setText("重新进入编辑器");
                        Toast.makeText(this, "内置资源读取失败：" + e.getMessage(), Toast.LENGTH_LONG).show();
                    });
                }
            }, "starter-content").start();
        });
    }
}

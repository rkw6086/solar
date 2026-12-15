# ML Kit loads its manifest registrars by name and calls their no-argument
# constructors through reflection when the QR scanner starts.
-keep class com.google.mlkit.** implements com.google.firebase.components.ComponentRegistrar {
    public <init>();
}

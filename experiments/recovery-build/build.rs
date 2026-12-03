fn main() {
    if std::env::var("TARGET").unwrap().contains("espidf") {
        embuild::espidf::sysenv::output();
    }
}

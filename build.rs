fn main() {
    // Recurso de ícone com ID 1: o gpui o carrega como ícone da janela/barra de tarefas e o Explorer o mostra no exe.
    embed_resource::compile("assets/doca.rc", embed_resource::NONE).manifest_optional().unwrap();
}

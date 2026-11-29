"""Render controlled product unit templates during release packaging."""
def write(tool,stage,product):
    server='bin/'+product
    template=(tool/'templates/server.service.in').read_text()
    text=template.replace('@PRODUCT@',product).replace('@SERVER@',server)
    (stage/'share/systemd'/f'{product}.service').write_text(text)

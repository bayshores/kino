# 3D models in script layers

Contents: Import a model, The module, Example, Video on a surface, Example, What does not work.

A script layer (the script-layers reference) can draw a 3D model with the bundled 3D library (`three`,
MIT license). Everything runs offline: nothing is fetched, the library ships with kino.

## Import a model

`project import /absolute/path/model.glb` gives a `src` such as `/api/media/<id>.glb`. A model is
at most 64 MB, and only a `.glb` works here (`.stl` and `.obj` go into a GPU program). To find a free
one: `library {"topic":"footage","kind":"model","search":"car"}`. Declare it as a `model` input and set its value to that `src`:
`inputs:[{key:"model", type:"model"}], values:{model:"/api/media/<id>.glb"}`.

## The module

- The only imports a script may have, written exactly like this:
  `import * as THREE from "three";` and
  `import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";`
- The model's bytes are an `ArrayBuffer` in `layer.models.<key>` (at setup) and
  `frame.values.<key>` (each draw). Parse it once in setup with
  `await new GLTFLoader().parseAsync(layer.models.model, "")`.
- Make the renderer on `layer.canvas` with `preserveDrawingBuffer: true` and `alpha: true`, call
  `renderer.setSize(layer.width, layer.height, false)` and `renderer.setPixelRatio(layer.pixelRatio)`.
- Animate from `frame.time` or `frame.progress` (or an animated number input), never from the
  library's own clock or an animation loop: `requestAnimationFrame` throws in a script layer.
- Call `renderer.render(scene, camera)` at the end of every draw.

## Example: a model that turns once

```js
import * as THREE from "three";
import { GLTFLoader } from "three/addons/loaders/GLTFLoader.js";

export default async function setup(layer) {
  const renderer = new THREE.WebGLRenderer({ canvas: layer.canvas, alpha: true, antialias: true, preserveDrawingBuffer: true });
  renderer.setPixelRatio(layer.pixelRatio);
  renderer.setSize(layer.width, layer.height, false);
  const scene = new THREE.Scene();
  scene.add(new THREE.AmbientLight(0xffffff, 1.5));
  const sun = new THREE.DirectionalLight(0xffffff, 2);
  sun.position.set(2, 3, 4);
  scene.add(sun);
  const camera = new THREE.PerspectiveCamera(35, layer.width / layer.height, 0.1, 100);
  camera.position.set(0, 0, 4);
  const gltf = await new GLTFLoader().parseAsync(layer.models.model, "");
  const model = gltf.scene;
  scene.add(model);
  return function draw(frame) {
    model.rotation.set(0.4, frame.progress * Math.PI * 2, 0);
    renderer.render(scene, camera);
  };
}
```

```json
{"op":"add_layer","layerType":"script","name":"cube","properties":{"x":560,"y":140,"width":800,"height":800,"script":"import * as THREE from \"three\";\nimport { GLTFLoader } from \"three/addons/loaders/GLTFLoader.js\";\n\nexport default async function setup(layer) {\n  const renderer = new THREE.WebGLRenderer({ canvas: layer.canvas, alpha: true, antialias: true, preserveDrawingBuffer: true });\n  renderer.setPixelRatio(layer.pixelRatio);\n  renderer.setSize(layer.width, layer.height, false);\n  const scene = new THREE.Scene();\n  scene.add(new THREE.AmbientLight(0xffffff, 1.5));\n  const sun = new THREE.DirectionalLight(0xffffff, 2);\n  sun.position.set(2, 3, 4);\n  scene.add(sun);\n  const camera = new THREE.PerspectiveCamera(35, layer.width / layer.height, 0.1, 100);\n  camera.position.set(0, 0, 4);\n  const gltf = await new GLTFLoader().parseAsync(layer.models.model, \"\");\n  const model = gltf.scene;\n  scene.add(model);\n  return function draw(frame) {\n    model.rotation.set(0.4, frame.progress * Math.PI * 2, 0);\n    renderer.render(scene, camera);\n  };\n}\n","inputs":[{"key":"model","type":"model"}],"values":{"model":"/api/media/<id>.glb"}}}
```

Replace `<id>.glb` with the `src` the import gave. A model far from 1 unit across needs the
camera moved (or `model.scale` set).

## Video on a surface

A `video` input puts a playing video on a surface, so one camera can fly between several screens.
Its value is an imported video's `src`. Each draw, `frame.values.<key>` is the picture of the
file's second `from + frame.time` (`from` is an input field, default 0) as an `ImageBitmap`, or
`null` with no file. It is silent, holds its last frame at the end, and is only valid during
that draw: give it to the texture again every draw, never keep it. A bitmap ignores `flipY`,
so turn the surface over as the example does. An `image` input gives a still the same way. Both
keep their own shape, 1920 px on the long side at most.

To make a 3D object belong in a shot, give the shot's own clip as a `video` input and use it as
what the object reflects (`from`: the clip layer's `mediaStart`), under a camera from `track`.

## Example: a camera that flies past two screens

```js
import * as THREE from "three";

export default function setup(layer) {
  const renderer = new THREE.WebGLRenderer({ canvas: layer.canvas, alpha: true, antialias: true, preserveDrawingBuffer: true });
  renderer.setPixelRatio(layer.pixelRatio);
  renderer.setSize(layer.width, layer.height, false);
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(40, layer.width / layer.height, 0.1, 100);
  const screen = (key, x, turn) => {
    const texture = new THREE.Texture();
    texture.colorSpace = THREE.SRGBColorSpace;
    texture.flipY = false;
    const mesh = new THREE.Mesh(new THREE.PlaneGeometry(1.6, 0.9), new THREE.MeshBasicMaterial({ color: 0x222222 }));
    mesh.position.x = x;
    mesh.rotation.y = turn;
    mesh.scale.y = -1;
    mesh.material.side = THREE.DoubleSide;
    scene.add(mesh);
    return { key, texture, mesh };
  };
  const screens = [screen("left", -1, 0.5), screen("right", 1, -0.5)];
  return function draw(frame) {
    for (const { key, texture, mesh } of screens) {
      const picture = frame.values[key];
      if (!picture) continue;
      texture.image = picture;
      texture.needsUpdate = true;
      mesh.material.map = texture;
      mesh.material.color.set(0xffffff);
      mesh.material.needsUpdate = true;
    }
    const at = -1 + 2 * frame.progress;
    camera.position.set(at, 0, 2.2);
    camera.lookAt(at, 0, 0);
    renderer.render(scene, camera);
  };
}
```

```json
{"op":"add_layer","layerType":"script","name":"screens","properties":{"x":0,"y":0,"width":1920,"height":1080,"script":"import * as THREE from \"three\";\n\nexport default function setup(layer) {\n  const renderer = new THREE.WebGLRenderer({ canvas: layer.canvas, alpha: true, antialias: true, preserveDrawingBuffer: true });\n  renderer.setPixelRatio(layer.pixelRatio);\n  renderer.setSize(layer.width, layer.height, false);\n  const scene = new THREE.Scene();\n  const camera = new THREE.PerspectiveCamera(40, layer.width / layer.height, 0.1, 100);\n  const screen = (key, x, turn) => {\n    const texture = new THREE.Texture();\n    texture.colorSpace = THREE.SRGBColorSpace;\n    texture.flipY = false;\n    const mesh = new THREE.Mesh(new THREE.PlaneGeometry(1.6, 0.9), new THREE.MeshBasicMaterial({ color: 0x222222 }));\n    mesh.position.x = x;\n    mesh.rotation.y = turn;\n    mesh.scale.y = -1;\n    mesh.material.side = THREE.DoubleSide;\n    scene.add(mesh);\n    return { key, texture, mesh };\n  };\n  const screens = [screen(\"left\", -1, 0.5), screen(\"right\", 1, -0.5)];\n  return function draw(frame) {\n    for (const { key, texture, mesh } of screens) {\n      const picture = frame.values[key];\n      if (!picture) continue;\n      texture.image = picture;\n      texture.needsUpdate = true;\n      mesh.material.map = texture;\n      mesh.material.color.set(0xffffff);\n      mesh.material.needsUpdate = true;\n    }\n    const at = -1 + 2 * frame.progress;\n    camera.position.set(at, 0, 2.2);\n    camera.lookAt(at, 0, 0);\n    renderer.render(scene, camera);\n  };\n}","inputs":[{"key":"left","type":"video"},{"key":"right","type":"video","from":2}],"values":{"left":"/api/media/<id>.mp4","right":"/api/media/<id>.mp4"}}}
```

Replace each `<id>.mp4` with a `src` from `project import`. For sound, add the same file as a
video or audio layer.

## What does not work

- A `.gltf` with separate `.bin` or texture files, Draco or meshopt compression, and KTX2
  textures: the import refuses them. Export one self-contained `.glb` (textures embedded, no
  compression) and import that.
- Any other import, a URL import or `import()`: refused at save. Put other code in the module.

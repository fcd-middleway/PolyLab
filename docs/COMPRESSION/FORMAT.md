# Format `.plyc`

Un fichier est un en-tête suivi de paquets. Chaque paquet raffine soit le maillage, soit une texture. Un fichier tronqué reste lisible jusqu'au dernier paquet complet.

Les entiers sont des `varint` (LEB128) et les flottants des `f32` petit-boutistes, sauf indication contraire. La référence est `progressive/stream.rs`.

## En-tête

1. Signature, version (1 octet), taille du reste de l'en-tête.
2. Drapeaux (1 octet) : bit 0, coordonnées de texture ; bit 1, composantes liées ; bit 2, sans perte.
3. Nombre de bits des positions, puis des coordonnées de texture (1 octet chacun).
4. Origine (3 flottants) et pas de quantification (1 flottant), puis étendue du modèle (3 entiers).
5. Avec coordonnées de texture : origine (2 flottants) et pas (1 flottant).
6. Nombres de sommets, de faces et d'arêtes du maillage complet, de paquets de maillage et de paquets de texture.
7. Textures : nom, largeur, hauteur, puis plans, niveaux d'ondelettes, plan de bits le plus haut et plancher (1 octet chacun).
8. Matériaux : nom et numéro de texture (0 si aucune).
9. Maillage de base : ce qui reste quand plus aucune arête ne peut être contractée, en général un sommet par composante.
10. Niveaux de détail : leur nombre, puis le nombre de paquets de chacun. Absent en version 1, où chaque paquet compte pour un niveau.

Le pas est le même sur les trois axes, comme le demande la thèse.

## En-tête des paquets

Un entier `n` : s'il est pair, un paquet de maillage de `n / 2` octets suit. S'il est impair, un paquet de texture suit, avec le numéro de la texture (1 octet) puis les données, pour `(n - 1) / 2` octets au total.

## Paquets de maillage

Un paquet correspond à une vague. Un niveau de détail en regroupe plusieurs. Le paquet décrit, dans l'ordre d'un arbre couvrant :

- les sommets à éclater ;
- la connectivité de chaque éclatement : arêtes et faces à créer, à dupliquer ou à répartir ;
- la position des deux sommets, par rapport au milieu de l'arête, dans un repère local entier ;
- les coordonnées de texture des coins, par paires.

Le décodeur peut s'arrêter après n'importe quel éclatement et reprendre ensuite.

Si le fichier est sans perte ou si ses composantes ont été liées, un dernier paquet retire les arêtes de liaison et donne l'écart exact entre les coordonnées quantifiées et celles d'origine.

## Paquets de texture

L'image passe par une transformation de couleur réversible, puis par des ondelettes 5/3 entières. Un paquet contient les plans de bits qui ont la même priorité visuelle, les plus visibles d'abord. Lus jusqu'au plancher 0, les paquets redonnent les pixels d'origine.

## Ordre des paquets

L'encodeur choisit l'ordre ; le décodeur le suit sans le connaître à l'avance.

| Règle | Principe |
|---|---|
| `Thesis` (défaut) | À chaque étape, le paquet qui donne la meilleure qualité MS-SSIM par octet (section 3.8) |
| `Gain` | Le plus grand gain de qualité par octet (expérimental) |
| `Proportional` | Même part des octets des deux côtés, sans mesure |

## Versions

- **1** : première version.
- **2** : table des niveaux de détail dans l'en-tête.
- **3** : les probabilités s'adaptent plus vite au début (décalage de 1 à 7 selon le nombre de bits déjà vus). Pour un nouveau triangle, le fichier indique d'abord quels coins reprennent une valeur connue, puis donne les autres : le troisième coin est prédit par similitude avec le triangle 3D, le deuxième est relatif au premier, et un premier coin sans voisin est écrit tel quel.

Le lecteur ouvre les trois versions.
